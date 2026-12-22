# Deploying the fleet

What runs where:

| Where | What | How |
|---|---|---|
| VPS, Docker Compose (`deploy/docker-compose.yml`) | `orchestrator`, `postgres` (pgvector), `hindsight` (memory), `iroh-relay`, `caddy` (HTTPS) | `docker compose up -d` |
| VPS host, outside Docker | `fleet node` (also hosts the brain Claude session) | systemd: `deploy/systemd/fleet-node.service` |
| Each Windows PC | `fleet node` | Scheduled Task at logon: `deploy/windows/install-node.ps1` |

Nodes run outside Docker because they start Claude Code with the user's own
login, git credentials and repositories.

Ports on the VPS:

| Port | Service | Public? | Purpose |
|---|---|---|---|
| 22/tcp | sshd | yes | administration |
| 80/tcp | caddy | yes | ACME challenges, redirect to HTTPS |
| 443/tcp | caddy | yes | web UI (`FLEET_DOMAIN`), relay (`RELAY_DOMAIN`) |
| 443/udp | caddy | optional | HTTP/3 |
| 7700/udp | orchestrator | yes | iroh QUIC: nodes connect here |
| 7842/udp | iroh-relay | yes | QUIC address discovery (iroh 1.x replaced STUN/3478 with this) |
| 8080/tcp | orchestrator | no (Docker network) | web UI, reached through Caddy |
| 8888, 9999/tcp | hindsight | 127.0.0.1 only | memory API (used by the orchestrator), control-plane UI |
| 5432/tcp | postgres | no (Docker network) | |

## 1. Prerequisites

- A VPS with Debian 12/13 or Ubuntu 24.04, a public IPv4 address, at least
  **4 GB RAM** (Hindsight's full image runs local embedding and reranker
  models: about 1.5-2 GB on its own) and 30 GB of disk.
- Docker Engine with the Compose plugin
  (<https://docs.docker.com/engine/install/>). Check: `docker compose version`.
- A domain you control, an Anthropic API key for Hindsight, and a Telegram account.

## 2. DNS

Create two records pointing at the VPS's public IPv4 address:

```
fleet.<domain>   A   <VPS IPv4>
relay.<domain>   A   <VPS IPv4>
```

Add `AAAA` records only if the VPS has working IPv6 and Docker publishes on it
(the default). The relay's QUIC address discovery listens on IPv4 only in this
setup. Wait until `dig +short fleet.<domain>` and `dig +short relay.<domain>`
return the IP: Caddy cannot get certificates before that.

## 3. Firewall

```sh
sudo ufw allow 22/tcp
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
sudo ufw allow 443/udp
sudo ufw allow 7700/udp
sudo ufw allow 7842/udp
sudo ufw enable
```

Do the same in your provider's cloud firewall if it has one.

> **Docker bypasses ufw.** Ports published by Docker are reachable even
> without a ufw rule. That is why the compose file publishes Hindsight on
> `127.0.0.1` only and Postgres not at all. Do not change those bindings to
> `0.0.0.0`.

## 4. Telegram (before the first start)

1. **Orchestrator bot.** In [@BotFather](https://t.me/BotFather): `/newbot`, and
   keep the token (`TELEGRAM_ORCHESTRATOR_TOKEN`). Then `/setprivacy` → choose
   the bot → **Disable**, so the bot sees every message in the group.
2. **Group.** Create a group, then in its settings turn on **Topics** (this
   makes it a supergroup with forum topics).
3. Add the bot to the group and **promote it to admin** with at least
   *Manage Topics*, *Delete Messages* and *Pin Messages*. The fleet uses only
   General, one "<project> · needs you" topic per project and the 📋 Inbox, and
   creates the topics itself. *Delete Messages* is what lets it delete the topics
   an older release made (task topics, "fyi", Slack mirrors, agent-communication,
   Rules, Retro, Roadmap) when it moves to this layout (see "The switch-over to
   the cut-down Telegram" in section 8); without the right it tells you once a
   day and waits.
4. **Chat ID and your user ID.** Send any message in the group, then:

   ```sh
   curl -s "https://api.telegram.org/bot<TOKEN>/getUpdates" | python3 -m json.tool
   ```

   - `message.chat.id` (starts with `-100`) → `TELEGRAM_CHAT_ID`
   - `message.from.id` (your account) → `TELEGRAM_OWNER_ID`

   Do this before starting the orchestrator: `getUpdates` returns nothing (or
   a 409 conflict) while another client is polling the same bot. If the result
   is empty, send another message and retry.
5. **No agent bots.** Only the orchestrator's bot posts; agents have no bots of
   their own (see "Agent bots" in `docs/plan.md`). A fleet that had them keeps
   their records and tokens in the database, unused, so a rollback to an older
   release still finds them; the bots stay in the group until you remove them by
   hand, which you may do once you will not roll back.

## 5. Configure and start the stack

```sh
sudo git clone https://github.com/Forevka/agent-management.git /opt/fleet
sudo chown -R "$USER" /opt/fleet
cd /opt/fleet/deploy
cp .env.example .env
chmod 600 .env
```

Fill in `.env`. Generate the secrets with:

```sh
for v in FLEET_MASTER_KEY HINDSIGHT_API_KEY HINDSIGHT_CP_ACCESS_KEY; do
  echo "$v=$(openssl rand -hex 32)"
done
for v in POSTGRES_PASSWORD FLEET_DB_PASSWORD HINDSIGHT_DB_PASSWORD; do
  echo "$v=$(openssl rand -hex 24)"
done
```

**Save `FLEET_MASTER_KEY` somewhere offline** (a password manager). It
encrypts stored secrets; database backups are useless without it.

Then:

```sh
docker compose config --quiet   # validates .env and the compose file
docker compose up -d --build
docker compose ps
docker compose logs -f orchestrator
```

The first start takes a while: the orchestrator image is compiled (several
minutes), Hindsight pulls a ~2 GB image and runs its migrations, and Caddy
requests the certificates. **The `iroh-relay` container restarts until Caddy has
the relay's certificate**; that is expected and stops within a minute or two
(`docker compose logs iroh-relay` then shows `QUIC server listening` and
`Reloaded the certificate`).

Check:

```sh
curl -I https://fleet.<domain>/                     # web UI through Caddy
curl -s -o /dev/null -w '%{http_code}\n' https://relay.<domain>/ping   # 200
curl -s -H "Authorization: Bearer $HINDSIGHT_API_KEY" http://127.0.0.1:8888/health
```

## 6. Join a node

**Setting one up with Claude Code?** Give the session on the new machine
[`deploy/NODE-SETUP.md`](NODE-SETUP.md) — for example: *"Read
https://raw.githubusercontent.com/Forevka/agent-management/main/deploy/NODE-SETUP.md and follow it."*
It is written for an agent: it detects the OS, installs the newest release after checking its
sums, and stops to ask you for the ticket, which projects to map and where they live.

Every node needs a one-time ticket from the orchestrator (or send `/invite` in the Telegram group):

```sh
cd /opt/fleet/deploy
docker compose exec orchestrator fleet invite
```

Get the node binary from the GitHub release (`fleet-<version>-x86_64-unknown-linux-gnu`
or `fleet-<version>-x86_64-pc-windows-msvc.exe`) and check it against
`SHA256SUMS` from the same release.

On each node, first log in to Claude Code as the user the node will run as
(`claude`, then `/login`, or set a token later in the web UI), and check that
`claude -p "say hi"` works.

> `fleet join` may install and start the node service by itself once that is
> implemented. The steps below are the explicit way; use one or the other, not
> both.

### The VPS host (Linux, systemd)

```sh
U=<user logged into Claude Code>
sudo install -m 0755 fleet-*-x86_64-unknown-linux-gnu /usr/local/bin/fleet
# `fleet join` keeps running as the node after joining. Stop it (Ctrl+C) once
# it logs "connected to orchestrator"; the service below takes over.
sudo -u "$U" env FLEET_DATA_DIR=/home/$U/.local/share/fleet FLEET_RELAY=https://relay.<domain> \
  fleet join <ticket>
sudo install -d -m 0755 /etc/fleet
sed "s/CHANGE_ME/$U/g" deploy/systemd/node.env.example | sudo tee /etc/fleet/node.env >/dev/null
sudo chown root:"$U" /etc/fleet/node.env && sudo chmod 0640 /etc/fleet/node.env
sudoedit /etc/fleet/node.env          # FLEET_RELAY, PATH
sed "s/CHANGE_ME/$U/g" deploy/systemd/fleet-node.service | sudo tee /etc/systemd/system/fleet-node.service >/dev/null
sudo systemctl daemon-reload
sudo systemctl enable --now fleet-node
journalctl -u fleet-node -f
```

The VPS node also hosts the orchestrator **brain** (the Claude session you talk
to in the General topic). Give it an empty working directory:

```sh
sudo -u "$U" mkdir -p /home/$U/fleet-brain
sudo -u "$U" env FLEET_DATA_DIR=/home/$U/.local/share/fleet fleet project map fleet /home/$U/fleet-brain
```

> **Where the brain runs matters.** The brain's changes wait for your Approve
> tap, but that gate only holds inside the orchestrator. On the machine itself
> the brain is a Claude session with a shell, running as the node's user:
>
> - The node's user must **not** be able to read `/opt/fleet/deploy/.env`
>   (it holds `FLEET_MASTER_KEY`, the orchestrator bot's token and the database
>   passwords), and must **not** be in
>   the `docker` group (that is root on the host, with the database and the
>   orchestrator's data). Keep `.env` owned by another user, mode `0600`.
> - Every run on a node shares that one OS user, so the brain can read other
>   runs' `.env` files and the node's `node.json` while they exist. Map only the
>   `fleet` project on the brain's node, or at least no project that has secret
>   folders bound, so there is nothing of value to read there.
> - Secret values are redacted from what agents send on (summaries, questions,
>   posts). That guards against carelessness, not against a brain or agent that
>   is trying to leak them.

Memory needs no setup on nodes: agents call `fleet agent memory ...` (taught by
the `fleet` skill the node loads into every session), and the orchestrator
forwards those calls to Hindsight. Each agent owns the banks under its prefix
`agent-<agent-id>`, a project's agents share `project-<slug>`, and the brain
may use any bank.

### A Windows PC

In a normal (not elevated) PowerShell, as the user logged into Claude Code:

```powershell
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-node.ps1 `
  -FleetExe .\fleet-<version>-x86_64-pc-windows-msvc.exe `
  -TrayExe .\fleet-tray-<version>-x86_64-pc-windows-msvc.exe `
  -Relay https://relay.<domain> -Ticket <ticket>
```

This copies `fleet.exe` to `%LOCALAPPDATA%\Programs\fleet` (added to the user
PATH), joins, and registers the Scheduled Task **fleet node** that starts at
logon and restarts the node whenever it exits. Logs:
`%LOCALAPPDATA%\fleet\logs\node.log`. The script's header explains why it is a
logon task and not a service. The node runs only while the user is logged on;
locking the screen is fine.

Remove it with `install-node.ps1 -Uninstall` (add `-RemoveData` to also delete
the node's key and state).

#### The tray app

`-TrayExe` (optional) installs `fleet-tray.exe` next to `fleet.exe`. While the
node runs it shows a tray icon; click it to map projects to folders on this PC
instead of running `fleet project map`. The project dropdown lists the
orchestrator's projects, kept current by the node, and mappings the
orchestrator does not know are flagged. Changes apply within 5 seconds, without
a restart.

- `fleet node` starts the tray once at startup if `fleet-tray.exe` sits next
  to it. The tray exits when the node stops. **Quit tray** in its menu closes it
  until the node next starts; set `FLEET_NO_TRAY=1` (user environment) to never
  start it. The node reads the variable when it starts, so restart the node
  (or log off and on) after changing it. `fleet join` never starts the tray.
- The node writes `status.json` (link state, the orchestrator's projects, its
  pid and start time) in its data directory for the tray. The tray edits only
  the `projects` key of `node.json`, under the same `node.json.lock` the node
  and `fleet project map` take; the node's settings in it are left as they are.
- The tray logs problems it cannot show in its window to
  `<data dir>\logs\tray.log` (the data dir is `%LOCALAPPDATA%\fleet\data` for
  an installed node).
- Without `-TrayExe`, the script picks up `fleet-tray.exe` or a release asset
  `fleet-tray-<version>-x86_64-pc-windows-msvc.exe` sitting next to `-FleetExe`
  (the newest, if there are several). Building it yourself: see
  `apps/tray/README.md`.


### After the first node: projects, agents, Claude

1. In Telegram, send `/web` to get a login link for the web UI.
2. **Agents** page: sets each agent's default Claude model and effort (empty: the
   fleet's `FLEET_MODEL` and Claude's default effort). The orchestrator may pick a
   model and effort per task only from `FLEET_ALLOWED_MODELS` and
   `FLEET_ALLOWED_EFFORTS` (see `deploy/.env.example`); a node whose Claude command
   sets `--model` or `--effort` keeps its own.
3. **Projects** page: create each project (its slug is what nodes map), bind
   secret folders, add Slack channels, and set its **repository URL** (a plain
   `https://`, `ssh://` or `git@host:path` URL — never one with a token in it).
4. Give each host its projects, either way:
   - **Assign** them on the node's page (**Nodes** → the node → *Assigned
     projects*). The first task for an assigned project placed there clones it
     into the node's projects root (default `~/fleet-projects/<slug>`, settable
     on the same page), maps it and starts. The node clones with **its own
     machine's git login**, so log in to git there once (`gh auth login`, the
     Git credential manager, or an ssh key); the fleet never holds git
     credentials. Git runs without ever prompting (no terminal, askpass or
     credential dialog); ssh runs in batch mode unless the machine set its own
     ssh command (`GIT_SSH_COMMAND`, `GIT_SSH` or `core.sshCommand`), which is
     kept as it is. A clone is stopped after 20 minutes, with everything git
     started. It is made in `<root>/.fleet-clone-<slug>-<random>` and renamed to
     `<root>/<slug>` only when it succeeded; those temporary directories are the
     only thing the node ever removes. A finished checkout of the same
     repository already at the target is used as it is; anything else there is
     refused, and nothing is deleted, unassigning included. The node does not
     clone onto a volume with less than 1 GB free. A clone that failed shows its
     reason on the node's page and takes no more tasks until you press
     **Retry** there (or change the URL, the root or the assignment). Nothing
     assigned is never cloned. A node must run the orchestrator's release to
     clone (it updates itself).
   - Or **map** a checkout by hand: `fleet project map <slug> <directory>`, or
     on Windows, from the tray app.

   A task goes to a node that has its project mapped before one that would
   have to clone it.
5. **Nodes** page: per node, set the Claude command (e.g. a full path to
   `claude.exe`) and authentication (the host's own login, a
   `claude setup-token` token, or an API key).
6. **Secrets** page: a folder named `slack` with `SLACK_USER_TOKEN` turns on
   the Slack feed (see "Slack and the secretary" below for the app that lets
   it see everything). A folder named `gchat` turns on Google Chat (see
   "Google Chat" below).
7. Write a request in the General topic.

8. **Kit** page (optional): the skills, plugins and MCP servers every node
   installs, for your own Claude Code there and for the agents. *Import from a
   node* reads what one machine has (its user-scope MCP servers, the skills in
   its Claude config dir, its user-scope plugins) and lets you tick what to take;
   an MCP server's whole config is sealed in the vault (`FLEET_MASTER_KEY`) and
   shown only masked; the database keeps its type and command or host. Every node
   level with the orchestrator's
   release then installs the kit — skills next to your own (a skill or user MCP
   server of the same name that the kit did not install is reported as a
   conflict and left alone), plugins and MCP servers through the node's `claude`
   CLI at user scope, so **each machine's `~/.claude.json` then holds those MCP
   secrets**, as `claude mcp add` would. Agent sessions get exactly the kit's
   enabled MCP servers plus the fleet's own (`--strict-mcp-config`); nothing else
   configured on a machine, so **import the MCP servers your agents use** once
   the nodes run this release. Any session on a node, the orchestrator's own
   included, runs as the same user and can read that machine's `~/.claude.json`.
   Each MCP server is a process per session: keep the list short.

Steps 3, 5 and 6 can also be done by asking the orchestrator in General (for
example "create project web and bind the Jira folder to it"). It proposes each
change in `fleet · needs you` and applies it only when you tap Approve. Secret
values and node tokens are still entered on the web pages: the orchestrator
sends you a login link to the right one.

### Slack and the secretary

The secretary reads **every** conversation you are in (DMs, group DMs, private
and public channels), in real time, through a Slack app in Socket Mode. With
only `SLACK_USER_TOKEN` set, the fleet still polls the channels mapped to
projects, as before, but the secretary sees nothing else.

In your Slack app (api.slack.com/apps → the app):

1. **Socket Mode** → turn on **Enable Socket Mode**. Create an app-level
   token with the `connections:write` scope: turning Socket Mode on may ask for
   one, or use **Basic Information** → **App-Level Tokens** → **Generate Token
   and Scopes**. That `xapp-...` token is `SLACK_APP_TOKEN`.
2. **OAuth & Permissions** → **User Token Scopes**: `channels:history`,
   `channels:read`, `groups:history`, `groups:read`, `im:history`, `im:read`,
   `mpim:history`, `mpim:read`, `users:read`, and `chat:write` (only for
   replies you approve).
3. **Event Subscriptions** → **Enable Events** → **Subscribe to events on
   behalf of users** (Slack's docs call these "Workspace Events"):
   `message.channels`, `message.groups`, `message.im`, `message.mpim`. Save.
   With Socket Mode on, no request URL is needed.
4. **Install** (or **Reinstall**) **to Workspace**, then copy the **User OAuth
   Token** (`xoxp-...`): that is `SLACK_USER_TOKEN`. Adding scopes later means
   reinstalling and copying the new token.
5. Fleet web UI → **Secrets** → folder `slack` → set both keys.

Slack's settings pages change now and then; if a name above differs, look for
the same setting nearby.

- **Keep the app internal** (do not distribute it). Internal apps keep the
  Tier 3 limits on `conversations.history`/`replies` (about 50 calls a minute)
  that catching up after an outage relies on; since 2025-05-29, apps that are
  distributed but not in the Marketplace get 1 call a minute and 15 messages a
  page.
- **Run one orchestrator per `SLACK_APP_TOKEN`.** Slack spreads events across
  all of an app's open connections, so a second process (a staging
  orchestrator, say) silently takes a share of the messages. The orchestrator
  logs a warning when Slack reports more than one connection.
- If the tokens stop working (revoked, wrong type), the orchestrator says so in
  General and stops the feed until the `slack` folder changes.

The secretary runs as its own session in `FLEET_BRAIN_PROJECT` (so on the
brain's node), on `FLEET_SECRETARY_MODEL` (Haiku by default). Its todos, rule
changes and answers appear in the **📋 Inbox** topic, created on first use;
write there to talk to it ("what did I miss since yesterday?", "ignore
#random"). The web UI's **Inbox** page lists open todos, rules and recent
triage. It gets no secrets, runs in an empty directory of its own, and may run
only `fleet agent` commands. The node it runs on must not add permission-widening
flags to Claude's command (`--dangerously-skip-permissions`, `--add-dir`,
`--permission-mode`, `--allowedTools`, `--settings`, `--tools`,
`--mcp-config`, `--plugin-dir`): the secretary is refused on such a node. Its settings
(digest hour, time zone, batching, retention) are in `deploy/.env.example`; how long
messages wait for it can also be set on the Inbox page, under **Settings**, which wins
and applies at once.

It is shown what you wrote yourself in those conversations, so it closes the todos you
have dealt with, says why, and leaves a **Reopen** button.

Every message the secretary cites (in a todo, an escalation note, a digest or
a reply draft) is labelled with where it came from, e.g. "Slack ·
#gitlab-notifications · Serdar" or "Google Chat · Project X · Olya", the same
way in Telegram and on `/inbox`.

### Replying from Telegram

Reply in the Inbox to one of the secretary's posts that cites a source
message (a todo, a note) with what you want said ("tell him Friday works").
The secretary drafts the actual message and posts a card with **Send**,
**Edit** and **Cancel**: nothing reaches Slack or Google Chat until you tap
Send. Reply to the card itself with new wording to replace the draft before
sending, word for word.

### Google Chat

Google Chat has no equivalent of Slack's Socket Mode, so this is a polling
feed (about every 30 seconds): the secretary sees new messages in every space
you are a member of, direct messages included, from the moment it starts (no
history import). Muted/notification settings are not exposed by this API, so
use an owner rule in the Inbox instead if you want a space treated as low
priority.

You need an OAuth **"authorized user" credential** (not a service account)
with these scopes: `chat.spaces.readonly`, `chat.messages.readonly` and
`chat.messages.create` (the last one only if you want to send replies). How
you obtain one is up to you (a Google Cloud OAuth client plus a one-time
consent flow, e.g. with `google-auth-oauthlib`, or any tool that writes the
standard "authorized_user" JSON). Fleet web UI → **Secrets** → folder
`gchat` → set:

- `GOOGLE_CLIENT_ID`
- `GOOGLE_CLIENT_SECRET`
- `GOOGLE_REFRESH_TOKEN`

If the refresh token is revoked, or its scopes no longer cover what the
secretary needs, the orchestrator says so in General and the feed stays off
until the `gchat` folder changes.

### Triage

Every request an agent makes of you (a plan, a question, a permission prompt,
an `ask`, a Slack reply it drafted) goes first to **triage**, a fourth standing
session in `FLEET_BRAIN_PROJECT` (so on the brain's node). It settles what your
standing orders cover, sends back to the agent what misses the brief, and brings
the rest to the project's "needs you", alone or several on one card of its own.
Whatever it has not decided reaches you anyway after a deadline, and everything
does at once while it is off or no node can run it. Some answers are yours
whatever the orders say: a reply sent in your name, a change to the fleet's
setup, starting work, a deliverable, and a permission that touches credentials.

It is on by default and needs nothing set up. Write its **standing orders** on
the web UI's **Triage** page (one text for every project, one per project); until
you write the fleet-wide ones, a narrow default stands. The same page turns it
off and on (your switch there wins over `.env`), shows what it holds and what it
settled, and starts a fresh session (also `/triage_reset` in Telegram). `/queue`
lists its cards. It runs sealed like the secretary: no secrets, no kit, an empty
directory, only `fleet agent`, and only on a node that runs the orchestrator's
release, so the brain's node must not add permission-widening flags to Claude's
command either. While triage runs, it also decides when a roadmap ticket moves
in Jira (see "The roadmap").

```sh
FLEET_TRIAGE=on                          # off turns it off
FLEET_TRIAGE_MODEL=sonnet
FLEET_TRIAGE_EFFORT=medium
FLEET_TRIAGE_DEADLINE_MINUTES=10         # a request the agent is blocked on
FLEET_TRIAGE_DEADLINE_FYI_MINUTES=120    # any other request
FLEET_TRIAGE_TURNS_PER_HOUR=30
FLEET_TRIAGE_DEBOUNCE_SECS=20            # requests that come together go together
```

### The orchestrator's database read

When no command shows the orchestrator what it needs, it may run one `select`
on the fleet's database itself (`fleet agent db`). It is a workaround for a
missing feature: each read names the capability it stands in for, is audited
(`brain.db_read`), and is meant to become a task that builds it (the daily
retrospective lists the day's reads). It reads as a role of its own,
`<database>_reader` (`fleet_reader` here), which the orchestrator creates, or
resets with a new password, at the first read after each start: it can log in
and select, nothing else, and not the secrets manager, bot tokens, invites,
login links, web sessions, the kit's sealed configs, attachments' bytes,
nodes' Claude logins, or the raw tool calls behind permission prompts. With
`log_statement = all` set on the server, Postgres logs that role's password as
a query parameter at each start; it reads no more than the tool does.

**The orchestrator's database user needs `CREATEROLE` for that.** The Compose
stack's `fleet` role does not have it; give it once, as the superuser:

```sh
docker compose exec postgres psql -U postgres -c 'ALTER ROLE fleet CREATEROLE'
```

On Postgres 16 (the stack's image) `CREATEROLE` only lets `fleet` manage the
roles it creates. On Postgres 15 or older it is close to superuser: there,
leave the read off instead. Without it the read says the user cannot create
the reader role, and nothing else is affected. The reader logs in over the
same connection as the orchestrator, so `pg_hba.conf` must let a role log in
with a password there (the stack's does).

```sh
FLEET_BRAIN_DB_READ=on                   # off, 0, false or no turns it off
```

### The daily retrospective

Once a day the fleet reviews its own day — tasks, your decisions and requests,
the agents' chatter, and what went wrong — and proposes improvements **to the
fleet itself**, as cards in the fleet project's "needs you" (its verdict is on
the web UI's Retro page). One tap on a proposal turns it into a task on the
fleet's own code; `/retro` lists them.

It is off until you give it an hour, and a proposal cannot become a task until
it has somewhere to work:

1. **A clone of this repository**, separate from any working tree you edit
   yourself, on a node that can actually build it — it needs `cargo`, `node`
   and (for the Postgres-backed e2e) a Postgres it may create databases in. A
   VPS with only `git` cannot verify a Rust change, so prefer a PC node:

   ```sh
   git clone https://github.com/<you>/agent-management.git C:\repos\fleet-src
   ```

2. **A project for it**, created like any other on the Projects page (slug
   `fleet-src` by default, `FLEET_RETRO_PROJECT` to change it), then mapped to
   that clone on the node that holds it:

   ```sh
   fleet project map fleet-src C:\repos\fleet-src
   ```

   Give it no secret folder: the work needs no fleet secret, and a secret is
   not how it should get push rights. The brief it gets says to work on the
   branch `proposal-p-{n}` cut from `origin/main`, keep `fmt`, `clippy` and the
   tests green, push that branch to origin as its own branch (CI runs on it),
   and never merge, force-push, open a PR or deploy. The push uses whatever git
   credentials the clone already has on that node (its credential helper, an
   SSH key); if it has none, the push fails and the work stays a local branch
   for you to push.

   **Protect `main` on the remote** (GitHub: a branch protection rule or ruleset
   on `main` that blocks direct pushes and requires a pull request). The brief
   is words to a model, not a barrier, and a merge to `main` is a release that
   the VPS rolls out within minutes; branch protection is what keeps an
   agent's wrong push from becoming one.

3. **The hour**, in `.env` (`FLEET_TIMEZONE` decides the zone), plus the model
   it should think with:

   ```sh
   FLEET_RETRO_HOUR=7
   FLEET_RETRO_MODEL=opus
   FLEET_RETRO_EFFORT=high
   ```

The retrospective holds no secrets, runs in an empty directory with only
`fleet agent` in its shell, and can do three things: propose, conclude, and
keep the people records. It cannot create a task, answer you, message an agent
or change a setting — every proposal waits for your tap.

**People records.** After its review it also creates and updates the records of
your colleagues the fleet deals with (position, projects, how to reach them,
language, observations, tags) from the day's messages and its memories — without
telling you. The orchestrator and the secretary read a person's card before
they write to them (for language and tone only). Review and correct them on the
web UI's People page: a field you set stays yours, and the retrospective can
only add to it. How many records one run may write:

```sh
FLEET_RETRO_MAX_PEOPLE=30
```

### The nightly archive and attachments

Every evening at 21:00 Kyiv time the orchestrator archives the tasks done at
least an hour before: they stay done, leave the board and the default lists, and
are still found by search, by their link and with the `archived` filter. Workflows are never archived, and a
task you write to again comes back by itself. Change the time or the zone, or
turn it off, in `.env`:

```sh
FLEET_ARCHIVE_AT=21:00            # or off
FLEET_ARCHIVE_TIMEZONE=Europe/Kyiv
```

Attachments (links and files a task produced) need nothing set up. Files are
stored in Postgres in 1 MiB pieces, so the backup below covers them; each may be
up to `FLEET_ATTACHMENT_MAX_MB` (50), and one task's files together up to
`FLEET_ATTACHMENT_TASK_MAX_MB` (200). An upload has an hour to finish and an
uploader at most three in progress. A file containing one of the project's
secret values is refused.

### Claude usage limits, cost and stuck runs

Nothing to set up. Each node's Claude reports its usage limits as it runs; when
a node runs out, new task runs there wait in the queue until the limit resets,
you are told once, and the tasks it cut off carry on by themselves after the
reset. The Nodes page shows how much of each node's 5-hour and weekly windows is
used. Every session's cost at API prices is kept and shown on its task (on a
subscription that measures use; it is not a bill).

A run that writes nothing for 30 minutes in the middle of a turn is marked on its
task's page as possibly stuck, and the orchestrator is told (it tells you if it
matters); the run is stopped after 2 hours (a message resumes it).
It is not judged while it waits on you, between turns, or while its node is
away. Change or turn off (`0`) either in `.env`:

```sh
FLEET_RUN_SILENT_WARN_MINUTES=30
FLEET_RUN_SILENT_STOP_MINUTES=120
```

A task keeps one Claude session from start to finish, and every call re-reads
all of it. A worker's or a feature owner's session whose context has grown to
700k tokens is compacted before its next turn: when it is resumed, or when it is
idle and a message arrives, never mid-turn. The orchestrator sends Claude's
`/compact`. The agent is then told what happened, given its brief again, and
told to ask its feature owner or the orchestrator about anything the summary
left unclear. A compaction that fails is not tried again for 6 hours. Change
the threshold (at least 100000), or turn it off (`0`), in `.env`:

```sh
FLEET_COMPACT_AT_TOKENS=700000
```

The orchestrator's brain is one conversation that goes on for months, so its
session is compacted too, the same way but sooner, at 300k tokens. The summary
keeps what you asked for and decided, and what the brain follows:

```sh
FLEET_BRAIN_COMPACT_AT_TOKENS=300000
```

The secretary's session is compacted as well, at 150k tokens: its todos, rules and
decisions are in the database, so little is lost.

```sh
FLEET_SECRETARY_COMPACT_AT_TOKENS=150000
```

An agent waiting on something a command can check, such as a pipeline or a
merge request, arms a watch (`fleet agent watch`) instead of a timer. Its node
runs the check where the agent works, every few minutes, and wakes the agent
only once the conditions hold: an exit code, a regex, a change in the output,
or a condition in words. A condition in words is judged by a small model in one
sealed `claude -p` call (no tools, no settings, no MCP servers), on the node's
Claude account, after the other conditions hold. Checks go only to a node on
this release with the project checked out. Change the model in `.env`:

```sh
FLEET_WATCH_MODEL=claude-haiku-5-5
```

### Claude accounts per project

Every node runs Claude under its own login (Personal) unless a project says otherwise. To run a
client's project under the client's subscription:

1. On a machine signed in to that subscription, run `claude setup-token` and copy the token it
   prints (a year-long OAuth token; it saves nothing on that machine). An Anthropic API key works
   too, billed per use.
2. In the web UI, Integrations → Claude accounts → **Add an account**, paste it, and press **Test**:
   a node signs in with it once and says which login Claude used.
3. On the project's settings page, choose the **primary** account and, if you allow it, a
   **fallback**. The project's work switches to the fallback when the primary runs out, and back,
   without telling you. With no fallback, the work waits.

Nothing goes in `.env`. A project's account is used only by nodes on the orchestrator's release; an
older node is given only runs on its own login, and a node on this release refuses a run of a
project with no Personal among its accounts that arrives without one of them, even from an older
orchestrator after a rollback. A rollback of the orchestrator alone therefore cannot start a client's
project on your personal login; a node rolled back too could (it knows no guard).

An account can have its own roadmap windows (Manage → Roadmap windows, "07:00,12:00,17:00", and
their length in minutes): its projects' tickets are planned in those, separately from Personal's.

### Joining your own Claude Code session

A Claude Code session you opened yourself on a machine that runs a node can join
the fleet: tell it to run `fleet session join` (the node's `fleet` must be on its
`PATH`, as the Windows installer puts it, and Claude Code must be its native build:
on Windows `claude.exe`, not an npm install, which runs as `node.exe`). The command
prints four letters and ends; you approve the join on a card in the fleet's own
"needs you" or on the web, which shows those letters, the folder and the process
that asked, and the session waits for your answer with `fleet session status
--wait`. From then on that session reads the fleet and works on a task of its own,
and its work shows on the task's page; whatever it does to other tasks or tickets
asks you on a card first. (The node tells your session apart by its process tree,
which another process of your Windows user could imitate: your approval is what
makes it yours.) Run `fleet session setup` once per machine to install the prompt
hook, so what the fleet writes to a joined session shows when you send your next
message (sessions started before it see messages only with their fleet commands).
`fleet session leave --handoff` has the fleet finish the task by resuming the same
session once you close the window. `fleet session` talks only to the node that
wrote `ipc.json` in its data folder (`FLEET_DATA_DIR`). Nothing to configure on
the orchestrator.

### The Jira page

Nothing to set up beyond a Jira key on each project (and its credential folder).
The orchestrator keeps a copy of every project's tickets, whatever sprint they
are in and whoever holds them, so the Jira page shows them all without asking
Jira. It reads what changed every 15 minutes and everything open every 6 hours;
"Read Jira now" on the page does a full read at once. Each account's last read,
and why it failed if it did, is on the page.

```sh
FLEET_JIRA_SYNC_MINUTES=15
FLEET_JIRA_FULL_SYNC_HOURS=6
FLEET_JIRA_MAX_ISSUES=1000      # per project
FLEET_JIRA_COMMENT_FETCHES=10   # changed tickets per account whose commenters are read
```

### Google Calendar

The web UI's Calendar page shows your Google calendars and lets you add, change
and delete events and answer invitations. It needs an OAuth **"authorized
user" credential** for your Google account with the `calendar` scope (or the
narrower `calendar.events` plus `calendar.calendarlist.readonly`), obtained as
for Google Chat above; one credential with the Chat scopes and `calendar`
serves both. Enable the Google Calendar API in its Cloud project. An app in
the "Testing" publishing state gets refresh tokens that expire after 7 days, so
publish it (an Internal app of a Workspace domain is fine).

Web UI → **Integrations** → Google Calendar → set `GOOGLE_CLIENT_ID`,
`GOOGLE_CLIENT_SECRET` and `GOOGLE_REFRESH_TOKEN` (they go to a secret folder of
their own, `gcal`, so the calendar may be another account than Chat), then
**Test**: it says which account it signed in as.

The orchestrator keeps a copy of the calendars you show (the Calendars filter
on the page) and reads what changed every few minutes, everything again once a
day, and when you press **Read now**. A change you make is written to Google
first, with the version you saw: an event changed in the meantime is refused
and shown as it is now. When an event has guests the page asks each time
whether to email them. A whole series is changed here only in its title, place
and notes; its times change one occurrence at a time (or in Google Calendar).
No agent reads the calendar.

```sh
FLEET_GCAL_SYNC_MINUTES=5
FLEET_GCAL_FULL_SYNC_HOURS=24
FLEET_GCAL_PAST_DAYS=90         # the window kept: this many days back...
FLEET_GCAL_FUTURE_DAYS=365      # ...and ahead
FLEET_GCAL_MAX_EVENTS=5000      # per calendar per read
```

### The roadmap

A project needs a Jira key, and its **Planning** switched on on its page (Off,
or Rolling N days; a project starts off). Every 15 minutes the orchestrator
reads each planning project's tickets assigned to the Jira account in its active
and future sprints (on the project's board when one is set) and shows them on the
Roadmap page as suggestions for the days ahead, estimated by the orchestrator.
You plan a ticket there (wherever the plan puts it, or onto a day's window within
its project's days), and it starts on its own when its usage window opens (at
most two per window). Nothing starts that you did not plan, but for a feature's
tickets, which its feature releases (also in a project whose planning is off). The
merge request's link goes on the Jira ticket as soon as the task links it; while
triage runs, triage decides when the ticket moves (it is told when the work
starts and when the MR is out, with the ticket's status); with triage off, the
ticket is moved to In Progress, then to In Review. Tune it in `.env`; the windows
are local times in `FLEET_TIMEZONE`:

```sh
FLEET_ROADMAP=1                          # 0 turns it off
FLEET_ROADMAP_DAYS=7                     # what Planning starts at when switched on
FLEET_ROADMAP_SESSIONS=07:00,12:00,17:00 # when windows open
FLEET_ROADMAP_WINDOW_MINUTES=300         # how long each lasts
FLEET_ROADMAP_SYNC_MINUTES=15
```

The account needs the transitions your workflow names *In Progress* and *In
Review* (also accepted: *Start Progress*, *Code Review*, *Review*, *Ready for
Review*). When a workflow has neither, a note on the task's page says so and the
ticket is left where it is.

### Planner sessions (off by default)

With `FLEET_PLANNER=1`, a new roadmap ticket of a project that a node on this
release runs is estimated by that project's **planner** (`<slug> planner` on
the Agents page) instead of by the orchestrator: one short session per ticket in
the project's checkout, with Read, Grep and Glob and only `fleet agent` in its
shell, in `dontAsk` mode, with no secrets, no kit MCP servers and no settings
files. It is a task of its own (`<slug>-<KEY>.estimate`), shown nowhere but the
ticket's panel on the Roadmap page. Once the ticket's work
is over, the same session is resumed to say why its estimate held or did not;
the numbers are the orchestrator's. A ticket the planner cannot estimate (no
free node within `FLEET_PLANNER_WAIT_MINUTES`, a session that ends twice
without an estimate, the daily cap reached) goes to the orchestrator as before.

```sh
FLEET_PLANNER=1                          # off unless set
FLEET_PLANNER_MODEL=sonnet               # default: FLEET_MODEL
FLEET_PLANNER_EFFORT=medium              # empty: Claude's own default
FLEET_PLANNER_DAILY_CAP=20               # tickets a day sent to planners
FLEET_PLANNER_WAIT_MINUTES=90            # before the orchestrator estimates it
FLEET_PLANNER_REVIEW_GRACE_MINUTES=60    # after the work is over
FLEET_PLANNER_REVIEW_PIN_HOURS=24        # waiting for the session's node
```

Stopping a planner's session (its task page on the web, `/stop`, or a run that
went silent) ends it for good: the orchestrator estimates the ticket, and the
planner does not review it.

Turn it on only after a real run on one ticket, and with every node on this
release (an older node is never given a planner session, so a project only it
runs stays with the orchestrator). Check in the planner task's transcript on the
web, with the real `claude` CLI:

- its init line: `dontAsk`, the tools `Read,Grep,Glob,Bash,Skill`, no setting
  sources, only the `fleet` MCP server;
- that Read, Grep and Glob work in the checkout, and that Read is refused
  outside it, including through a symlink in the checkout that points out of it;
- that a write, an edit or any shell command but `fleet agent` is refused, and
  that a compound one (`fleet agent … && …`, `$(…)`) is refused too;
- that `fleet agent estimate submit … --note - <<'EOF' … EOF` (a heredoc) is
  accepted under `Bash(fleet agent:*)`;
- whether the project's `.claude/skills`, `.claude/commands`, `.claude/agents`
  and the kit's skills are loaded with `--setting-sources ""` (they should not
  be);
- whether the session loads the auto memory Claude keeps for the checkout
  (`~/.claude/projects/<the checkout>/memory`, the owner's own notes for that
  repository) under `--setting-sources ""` with no `--settings`. If it does and
  that is unwanted, the node could give the planner a `--settings` file whose
  `autoMemoryDirectory` is an empty folder of its own, as it does for workers;
  whether `--settings` is honoured with no setting sources is untested;
- how resuming a session that no longer exists fails (the fleet expects a
  non-zero exit before any output, and then starts a fresh session);
- that the estimate landed on the ticket.

Until then, leave it off.

**Rolling back.** Before rolling back past this release with `FLEET_PLANNER=1`,
set it to `0`, restart, and wait until no estimate task is running
(`select id from tasks where kind = 'estimate' and running` returns nothing).
The previous release does not know a planner's session is sealed: one that ends
under it would be reported in General as an ordinary task, and could then be
resumed as one. Once none is running, a rollback leaves it nothing to run:
requests wait in the database rather than as queued tasks, and between runs an
estimate task has no agent.

## 7. Backups

`deploy/scripts/backup.sh` dumps both databases and the roles, and archives
the orchestrator's data volume (which holds `node.key`, its iroh identity). It
keeps 14 days by default. Run it nightly from cron on the VPS:

```sh
sudo touch /var/log/fleet-backup.log && sudo chown "$USER" /var/log/fleet-backup.log
crontab -e
# 17 3 * * * /opt/fleet/deploy/scripts/backup.sh >> /var/log/fleet-backup.log 2>&1
```

Run it once by hand and check `deploy/backups/<timestamp>/`. Then copy that
folder off the VPS regularly (restic, rclone, rsync to another machine): a
backup on the same disk does not survive losing the VPS. `.env` is not in the
backup; keep it (especially `FLEET_MASTER_KEY`) in your password manager.

### Restore

On a fresh VPS, set up `.env` with the **same** values, then:

```sh
cd /opt/fleet/deploy
docker compose up -d postgres          # first start creates roles, databases, extensions
B=backups/<timestamp>
docker compose exec -T postgres pg_restore -U postgres -d fleet     --clean --if-exists < $B/fleet.dump
docker compose exec -T postgres pg_restore -U postgres -d hindsight --clean --if-exists < $B/hindsight.dump
docker compose build orchestrator
docker compose run --rm --no-deps -T --entrypoint tar orchestrator -C /var/lib/fleet -xzf - < $B/fleet-data.tar.gz
docker compose up -d
```

`globals.sql` is only needed if you restore into a server where the init script
did not run (it recreates the `fleet` and `hindsight` roles).

## 8. Updating

### Automatically: a merge to main is a deploy

**Merging into `main` deploys.** When CI passes on `main`, its `Tag and release` job tags
that exact commit with the next patch version (`v0.2.0`, `v0.2.1`, …) and dispatches
`release.yml`, which publishes the binaries with SHA-256 sums. On the VPS,
`fleet-update.timer` notices the new release within five minutes and rolls it out.
A merge that changes only Markdown files or `docs/` runs no CI (`paths-ignore` in `ci.yml`),
so it makes no release and nothing is rolled out; it ships with the next release.


1. checks the tag is **on `main`** — a tag pushed anywhere else is refused, so the owner's
   merge stays the only way in — then checks it out in `/opt/fleet` and builds its image
   (`FLEET_VERSION=<tag>`);
2. **dry-runs its migrations against the live database** (`fleet migrate --dry-run`: all
   pending migrations in one transaction, then rolled back) and stops if any fails —
   CI's empty database cannot show what a migration does to rows that already exist. It
   also refuses what a real start would (a half-applied or edited migration). It waits at
   most 5 s for a lock, so it never stalls the live orchestrator; a dry run that ran out of
   time waiting is retried next tick rather than counted as a failure;
3. backs the database up to `/root/backups/fleet-before-<tag>.sql.gz` (the newest ten are
   kept) and checks the dump is real;
4. swaps the image in and waits for 20 s of continuous health (running, the right version,
   the web answering), **rolling back to the previous image** if it does not get there —
   and health-checking that too, so the message says whether the rollback really worked.
   Rolling back is possible because the migrator ignores migrations it does not know and new
   columns are nullable or defaulted (CLAUDE.md);
5. updates this host's node once no agent is running on it, or after two hours regardless
   (runs resume from their sessions). A node binary that will not start is put back and
   not tried again until the next release.

After any failure `/opt/fleet` is put back on the commit that is running, so a hand deploy
cannot build the release the updater rejected. It says what it did in the Telegram group —
quietly on success, loudly on failure. A release that failed is not retried; the next one
is. To retry it anyway: `rm /var/lib/fleet-update/failed-<tag>`.
`journalctl -u fleet-update` has the detail, and `fleet --version` on any binary says which
release it is.

**The updater runs as root, so it is the one part of a release that never updates itself.**
systemd runs the installed copy, `/usr/local/sbin/fleet-update`; when a release changes
`deploy/update/fleet-update.sh`, the group is told once, and a person applies it after
reading it. Install it once:

```sh
install -m 0755 /opt/fleet/deploy/update/fleet-update.sh /usr/local/sbin/fleet-update
cp /opt/fleet/deploy/update/fleet-update.{service,timer} /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now fleet-update.timer
systemctl start fleet-update        # one run now; then `journalctl -u fleet-update`
```

**The affectUI access key.** The web UI is built on affectUI Pro, which is fetched from its
registry while the image builds and never committed (the repository is public; see
`apps/web/DESIGN.md`). The build reads the key from a root-only file next to `.env`, handed to
Docker as a build secret, so it ends up in no image layer (and the Pro source is deleted in the
same build step). While the file is missing the updater deploys nothing and says so once — the
release is not marked failed, and goes out within five minutes of the file appearing — and
`docker compose build` fails:

```sh
install -m 0600 /dev/null /opt/fleet/deploy/affectui.token
printf '%s\n' 'aui_…' > /opt/fleet/deploy/affectui.token   # the key from affectui.com/account/downloads
```

CI and the release workflow read the same key from the repository secret `AFFECTUI_TOKEN`
(`gh secret set AFFECTUI_TOKEN`), and a developer builds with it in the environment.

### The switch-over to the cut-down Telegram

The release that introduced triage also cut Telegram down to General, one "<project> · needs
you" per project and the 📋 Inbox. Tasks have no topics any more (their work is on their web
pages), and the "fyi", Slack mirror, agent-communication, Rules, Retro and Roadmap topics go
away. **Before deploying it, give the orchestrator bot the *Delete messages* admin right** in
the group (group settings → Administrators → the bot).

Once it runs, the orchestrator moves an existing fleet over by itself, from housekeeping:

1. what is still open in a topic that goes away is posted again where it now belongs
   (non-blocking requests and the sprint plan in their "needs you", the retrospective's open
   proposals in the fleet project's "needs you"); copies in task topics and the habit and
   workflow cards are dropped, since the web has them;
2. every task's topic, the "fyi" topics, the Slack mirror topics and the retired standing
   topics are deleted, 25 at a time. The 📋 Inbox and the "needs you" topics stay;
3. it says so once in General, silently. A fleet that never had those topics is told nothing.

Its progress is kept in the database, so a restart resumes it. Without *Delete messages* it
tells you so in General once a day and waits; grant the right and it carries on at its next
attempt, a day after the refusal. Agents' requests go to triage from the start, and to you as
before until a node on this release can run triage (a Windows node updates itself once its
agents are idle).

**Do not roll back past this release** unless you must. The data is safe (every change in its
migrations is an addition), but the previous release works badly on it: a task this release
made, or whose topic the switch-over deleted, has no topic, and the previous release posts
such a task's checklist, progress and "Done" into General; what you write in a "needs you"
topic (other than a reply to an item) is dropped there; it opens a topic for each new task and
the standing topics again on their first use; and the switch-over does not run a second time
after you roll forward again. Task topics it made are deleted once their task is over and
quiet (`FLEET_TOPIC_DELETE_AFTER_MINUTES`); delete any standing topic it made by hand.
Requests triage was still holding were never posted to Telegram: find them on the web.

### By hand

**The stack** — from `main`. Deploy only what CI called green, and prefer letting the
updater do it: by hand you skip the migration dry run, which is the step that would have
caught the 2026-11-20 outage.

```sh
cd /opt/fleet && git fetch origin && git merge --ff-only origin/main
cd deploy
docker compose build orchestrator      # or set FLEET_IMAGE=ghcr.io/<owner>/fleet:<version> and: docker compose pull orchestrator
docker compose pull postgres hindsight iroh-relay caddy
docker compose up -d
docker image prune -f
```

- Hindsight and iroh-relay are pinned (`HINDSIGHT_VERSION`,
  `IROH_RELAY_VERSION` in `.env`). Raise them deliberately: keep the relay in
  step with the `iroh` version in `Cargo.lock`, and read Hindsight's release
  notes (it migrates its database on start).
- `pgvector/pgvector:pg16` stays on Postgres 16. A major Postgres upgrade
  needs a dump and restore (section 7), not just a new tag.
- Take a backup first (`deploy/scripts/backup.sh`).

**Nodes:** the VPS's own node follows automatically (above), and so do Windows nodes on
release v0.2.4 or later installed with the current `install-node.ps1` (its launcher is what
lets a node replace itself: `FLEET_SELF_UPDATE=1`). When such a node connects running an older
release than the orchestrator, the orchestrator tells it which release to move to. The node:

1. downloads its binary from that release — only from the GitHub repository it was itself
   built from (`FLEET_RELEASE_REPO` at build time, default `Forevka/agent-management`), https
   only — and refuses it unless it matches the release's `SHA256SUMS` and says
   `fleet <version>` when run. A release's files appear 10–15 minutes after its tag, usually
   after the orchestrator already runs it, so a failed attempt is retried (5 minutes, doubling
   to 2 hours) until it lands or a newer release replaces it;
2. waits until none of its agents is running — two hours at most, or a day while one waits on
   you (a plan to approve or a permission to grant), so an update does not throw away a pending
   approval. After that
   the runs are stopped; the next message to their tasks picks them up from their sessions;
3. moves its own exe aside to `fleet.old.exe`, puts the new one in place and exits. The
   launcher starts the new one five seconds later.

The new binary must then reach the orchestrator within 30 minutes and stay up 10 more before
`fleet.old.exe` is deleted. If it dies within a minute three times in a row, the launcher puts
`fleet.old.exe` back and writes the bad release to `fleet.rejected`; that release is not taken
again, the next one is. If it never connects, the previous binary goes back too, but the
release is tried again later — the machine may only have been offline. A hand-built orchestrator (`fleet --version` ends
in `-dev`) offers nothing, and nodes on v0.2.3 or older, or hand builds, are never offered
anything (they cannot read the notice). `node.log` (`%LOCALAPPDATA%\fleet\logs`) says what a
node did. The tray app is not part of a self-update: rerun the installer for a new
`fleet-tray.exe`.

Linux nodes other than the VPS's keep their binary in root's `/usr/local/bin`, which the
node (running as its own user) cannot write, so they say an update is available and leave it
to you. Update them by hand — and **whenever the
`fleet agent` CLI changed**, not only on a protocol bump: that CLI lives in the
node's binary, so a new agent command (or a changed one) simply does not exist
for the sessions on a node still running the old one. The orchestrator will
offer the tool, the agent will call it, and it will get "unrecognised
subcommand".

- Linux: replace `/usr/local/bin/fleet`, then `sudo systemctl restart fleet-node`.
  On the VPS the binary comes out of the image that was just built:

  ```sh
  CID=$(docker create fleet:local)
  docker cp "$CID:/usr/local/bin/fleet" /usr/local/bin/fleet.new
  docker rm -v "$CID"
  mv /usr/local/bin/fleet.new /usr/local/bin/fleet && chmod 755 /usr/local/bin/fleet
  sudo systemctl restart fleet-node
  su - fleet -c 'fleet agent --help'   # check it is the new one
  ```
- Windows: rerun `install-node.ps1 -FleetExe <new exe> -TrayExe <new tray exe>`
  (no `-Ticket`). It stops the node and the tray, replaces the binaries and
  restarts the task; the node's key is kept.
- A release that raises the protocol version (`PROTOCOL_VERSION` in
  `crates/proto`) refuses nodes on the old version with "protocol version N is
  not supported" — and names the release to update to, which Windows nodes from v0.2.4 on
  then install by themselves; older nodes are updated by hand. Version 3 added the project
  list for the tray app. Avoid a bump where you can: the update notice and the disk reports
  (v0.2.4) were added without one — the orchestrator sends the new messages only to nodes
  whose release can read them, and a node reports its disk only when asked.

## Troubleshooting

- **Relay keeps restarting:** `docker compose logs iroh-relay`. "failed to
  read" the certificate means Caddy has not got it yet: check
  `docker compose logs caddy` for ACME errors (DNS not pointing here, port 80
  or 443 blocked). The relay expects the certificate from Let's Encrypt; the
  `RELAY_DOMAIN` block in the `Caddyfile` pins that issuer.
- **Nodes only connect through the relay:** check that 7700/udp and 7842/udp
  are open in every firewall in front of the VPS, and that `FLEET_PUBLIC_ADDR`
  is the VPS's public IP. If direct connections still fail, run the
  orchestrator with `network_mode: host` (and drop its `ports:`), which removes
  Docker's NAT from the UDP path.
- **Hindsight unhealthy:** `docker compose logs hindsight`. The first start
  can take several minutes; an Anthropic key error shows up on the first
  retain, not at start.
- **Bot gets no messages:** privacy mode still on (BotFather `/setprivacy`), or
  the bot is not an admin. After changing privacy mode, remove the bot from
  the group and add it again.

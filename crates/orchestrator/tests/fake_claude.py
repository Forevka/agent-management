#!/usr/bin/env python3
"""A stand-in for `claude -p --input-format stream-json --output-format stream-json`.

It follows the fleet's headless contract closely enough for end-to-end tests: it prints an
init event with a session id, reads user messages and control requests from stdin, and calls
fleet tools through the node's loopback IPC exactly as the `fleet mcp` shim would (the shim
itself is tested separately).
"""
import base64
import hashlib
import json
import os
import socket
import sys
import time
import uuid


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def arg(name):
    argv = sys.argv
    return argv[argv.index(name) + 1] if name in argv else None


def kit_cli(argv):
    """`claude plugin ...` and `claude mcp ...`, as the node's kit runs them.

    Every call is logged, and its effect is made on the config files the way the real CLI makes
    it (verified against claude 2.1), so the node's next look sees the result. Only ever inside
    CLAUDE_CONFIG_DIR: a test must never touch the developer's own ~/.claude.
    """
    cfg = os.environ.get("CLAUDE_CONFIG_DIR")
    if not cfg:
        sys.stderr.write("refusing: CLAUDE_CONFIG_DIR is not set\n")
        return 2
    with open(os.path.join(cfg, "fake-cli.log"), "a") as f:
        f.write(json.dumps(argv) + "\n")

    def load(path, default):
        try:
            return json.load(open(path))
        except (OSError, ValueError):
            return default

    def save(path, value):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        json.dump(value, open(path, "w"), indent=2)

    claude_json = os.path.join(cfg, ".claude.json")
    plugins = os.path.join(cfg, "plugins")
    installed_path = os.path.join(plugins, "installed_plugins.json")
    known_path = os.path.join(plugins, "known_marketplaces.json")
    rest = [a for a in argv if a not in ("--scope", "user")]
    if rest[:2] == ["mcp", "add-json"]:
        name, config = rest[2], json.loads(rest[3])
        data = load(claude_json, {})
        servers = data.setdefault("mcpServers", {})
        if name in servers:
            print("MCP server %s already exists in user config" % name)
            return 1
        # As the real CLI stores it: only the keys it knows, and a stdio server always has args.
        known = ("type", "command", "args", "env", "url", "headers", "oauth")
        config = {k: v for k, v in config.items() if k in known}
        if config.get("type", "stdio") == "stdio":
            config.setdefault("args", [])
        servers[name] = config
        save(claude_json, data)
        print("Added MCP server %s to user config" % name)
        return 0
    if rest[:2] == ["mcp", "remove"]:
        data = load(claude_json, {})
        if data.get("mcpServers", {}).pop(rest[2], None) is None:
            print('No MCP server named "%s" in user scope' % rest[2])
            return 1
        save(claude_json, data)
        return 0
    if rest[:3] == ["plugin", "marketplace", "add"]:
        source = rest[3]
        name = source.rstrip("/").split("/")[-1].removesuffix(".git")
        known = load(known_path, {})
        known[name] = {"source": {"source": "github", "repo": source}}
        save(known_path, known)
        return 0
    if rest[:2] == ["plugin", "install"]:
        plugin_id = rest[2]
        if plugin_id.split("@")[-1] not in load(known_path, {}):
            print("Plugin %s not found in any marketplace" % plugin_id)
            return 1
        installed = load(installed_path, {"version": 2, "plugins": {}})
        installed["plugins"][plugin_id] = [{"scope": "user", "version": "1.0.0"}]
        save(installed_path, installed)
        return 0
    if rest[:2] == ["plugin", "uninstall"]:
        installed = load(installed_path, {"version": 2, "plugins": {}})
        installed["plugins"].pop(rest[2], None)
        save(installed_path, installed)
        return 0
    sys.stderr.write("fake claude: unknown command %r\n" % argv)
    return 1


# `fake_claude.py old-cli ...` (as a node's command) plays a CLI from before
# `--strict-mcp-config`: it does not list the flag, and refuses a run that gives it.
OLD_CLI = len(sys.argv) > 1 and sys.argv[1] == "old-cli"
if OLD_CLI:
    sys.argv.pop(1)
if len(sys.argv) > 1 and sys.argv[1] in ("plugin", "mcp"):
    sys.exit(kit_cli(sys.argv[1:]))
# The node asks once whether this CLI can hold a session to its MCP config.
if sys.argv[1:] == ["--help"]:
    print("Usage: claude [options] [command] [prompt]")
    print("  --mcp-config <configs...>   Load MCP servers from JSON files or strings")
    print("  --include-partial-messages  Include partial message chunks as they arrive")
    if not OLD_CLI:
        print("  --strict-mcp-config         Only use MCP servers from --mcp-config")
    sys.exit(0)
if OLD_CLI and "--strict-mcp-config" in sys.argv:
    sys.stderr.write("error: unknown option '--strict-mcp-config'\n")
    sys.exit(1)

# A watch's judge (the node's `watch.rs`): one `-p` call with a JSON schema, answered on stdout
# as the real CLI does (`--output-format json`, the answer in `structured_output`). It refuses a
# call that is not sealed. Its rule: the condition holds when the check's output says RED.
if "--json-schema" in sys.argv:
    sealed = all(a in sys.argv for a in
                 ("-p", "--tools=", "--setting-sources=", "--strict-mcp-config",
                  "--no-session-persistence"))
    prompt = sys.stdin.read()
    if not sealed or "--mcp-config" in sys.argv:
        print(json.dumps({"type": "result", "is_error": True, "result": "not sealed: %r" % sys.argv}))
        sys.exit(1)
    seen = prompt.split("<output>", 1)[-1].split("</output>", 1)[0].strip()
    wake = "RED" in seen
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                      "total_cost_usd": 0.001, "result": "",
                      "structured_output": {
                          "wake": wake,
                          "why": "judged by %s" % arg("--model"),
                          "summary": ("the check said: %s" % seen.splitlines()[-1]) if wake else ""}}))
    sys.exit(0)

# The same environment `fleet agent ...` reads in a real session.
mcp = {"FLEET_IPC_ADDR": os.environ["FLEET_IPC_ADDR"], "FLEET_IPC_TOKEN": os.environ["FLEET_IPC_TOKEN"]}
host, port = mcp["FLEET_IPC_ADDR"].rsplit(":", 1)
mcp_servers = json.load(open(arg("--mcp-config")))["mcpServers"]
assert mcp_servers["fleet"]["args"] == ["mcp"]


def tool(name, args):
    s = socket.create_connection((host, int(port)))
    s.sendall((json.dumps({"token": mcp["FLEET_IPC_TOKEN"], "tool": name, "args": json.dumps(args)}) + "\n").encode())
    data = b""
    while not data.endswith(b"\n"):
        chunk = s.recv(65536)
        if not chunk:
            break
        data += chunk
    s.close()
    resp = json.loads(data)
    out({"type": "tool_result", "tool": name, "ok": resp["ok"], "result": resp["result"]})
    return resp


# A session that no longer exists (its file was removed, or it lived on another machine): the CLI
# refuses to resume it and exits with an error before it says anything.
if (arg("--resume") or "").startswith("gone-"):
    sys.stderr.write("No conversation found with session ID: %s\n" % arg("--resume"))
    sys.exit(1)
session = arg("--resume") or "sess-" + uuid.uuid4().hex[:8]
out({"type": "system", "subtype": "init", "session_id": session, "model": arg("--model"),
     "permission_mode": arg("--permission-mode"), "role_prompt": bool(arg("--append-system-prompt")),
     # Every --model given (the last one wins in the real CLI) and the pre-approved tools.
     "models": [sys.argv[i + 1] for i, a in enumerate(sys.argv[:-1]) if a == "--model"],
     "allowed_tools": arg("--allowedTools"), "tools": arg("--tools"), "effort": arg("--effort"),
     "efforts": [sys.argv[i + 1] for i, a in enumerate(sys.argv[:-1]) if a == "--effort"],
     "strict_mcp": "--strict-mcp-config" in sys.argv, "setting_sources": arg("--setting-sources"),
     # The servers this session gets, and where its config is (a per-run file the test checks).
     "mcp_servers": sorted(mcp_servers), "mcp_config": arg("--mcp-config"),
     # How long the CLI lets an MCP call run, and stay silent, before aborting it: a plan waits on
     # the owner silently, so both must outlast them.
     "mcp_timeouts": {"call": os.environ.get("MCP_TOOL_TIMEOUT"),
                      "idle": os.environ.get("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT")},
     # Which logins it was given (names only, never values): a project's Claude account signs
     # the run in with exactly one (see the orchestrator's `accounts`).
     "auth_env": sorted(n for n in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN",
                                    "CLAUDE_CODE_OAUTH_TOKEN") if os.environ.get(n)),
     # Which login it used, as 2.1.268 says it: `none` for a setup-token token (as for the
     # machine's own /login), `ANTHROPIC_API_KEY` for a key. One token stands for a machine whose
     # Claude settings carry an apiKeyHelper, which beats the token.
     "apiKeySource": ("apiKeyHelper" if os.environ.get("CLAUDE_CODE_OAUTH_TOKEN") == "sk-ant-oat01-helper"
                      else "ANTHROPIC_API_KEY" if os.environ.get("ANTHROPIC_API_KEY") else "none")})
# A run cut off by its account's usage limit (the e2e's accounts flow): the CLI's own words.
if os.environ.get("CLAUDE_CODE_OAUTH_TOKEN") == "sk-ant-oat01-exhausted":
    out({"type": "result", "subtype": "error_during_execution", "is_error": True,
         "result": "Claude AI usage limit reached|%d" % (time.time() + 7200), "total_cost_usd": 0.0})
    sys.exit(0)
# A token the API refuses, as 2.1.268 words it. The session stays open, refusing every turn, and
# exits with an error once its input closes.
if os.environ.get("CLAUDE_CODE_OAUTH_TOKEN") == "sk-ant-oat01-refused":
    refused = {"type": "result", "subtype": "success", "is_error": True, "total_cost_usd": 0.0,
               "result": "Failed to authenticate. API Error: 401 Invalid bearer token"}
    for line in sys.stdin:
        if json.loads(line).get("type") == "user":
            out(refused)
    sys.exit(1)
# The kit's servers' env as the session sees it: a careless session printing it must not get the
# values into the transcript.
out({"type": "mcp_env", "env": {n: s.get("env", {}) for n, s in mcp_servers.items() if n != "fleet"}})

skill = os.path.join(arg("--plugin-dir"), "skills", "fleet", "SKILL.md")
out({"type": "skill", "present": os.path.exists(skill), "role": os.environ.get("FLEET_ROLE"), "cwd": os.getcwd()})
secrets_dir = os.environ.get("FLEET_SECRETS_DIR", "")
out({"type": "secrets", "files": sorted(os.listdir(secrets_dir)) if os.path.isdir(secrets_dir) else []})


def jira_token():
    # A careless agent quoting a secret it read: the orchestrator must not pass it on.
    jira = open(os.path.join(secrets_dir, "jira.env")).read()
    return [l.split("=", 1)[1] for l in jira.splitlines() if l.startswith("JIRA_API_TOKEN=")][0]


cut_off = False
turns = 0
for line in iter(sys.stdin.readline, ""):
    msg = json.loads(line)
    if msg.get("type") == "control_request":
        out({"type": "control_seen", "request": msg["request"]})
        continue
    text = msg["message"]["content"]
    # The real CLI starts every turn with an `init`, not only the process; here only the sessions
    # whose turns the orchestrator keeps do (other tests count a process by its `init`).
    turns += 1
    starts = turns > 1 and os.environ.get("FLEET_ROLE") in ("orchestrator", "secretary")
    if starts and not text.startswith("/compact "):
        out({"type": "system", "subtype": "init", "session_id": session})
    # The machine's own login running out mid-session (the accounts flow), as 2.1.331 reports it:
    # a `rate_limit_event` saying `rejected`, and a turn that ends in an error saying so. The real
    # CLI keeps such a session open, signed in with the login that ran out; this one exits with an
    # error once its input closes, as a cut-off CLI may.
    if "node-limit-probe" in text:
        cut_off = True
        resets = int(time.time()) + 3600
        out({"type": "rate_limit_event", "rate_limit_info": {
            "status": "rejected", "resetsAt": resets, "rateLimitType": "five_hour",
            "unifiedWindows": {"five_hour": {"utilization": 1.0, "status": "rejected",
                                             "resetsAt": resets}}}})
        out({"type": "result", "subtype": "success", "is_error": True,
             "result": "You've hit your limit · resets 3pm", "total_cost_usd": 0.0})
        continue
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": "got: " + text[:400]}]}})
    # A planner reviewing its own estimate: words only, and the numbers it tries to give anyway
    # must be left out. Before the estimate request: a fresh review session gets the digest alone.
    if "[Estimate review " in text:
        key = text.split("[Estimate review ", 1)[1].split("]", 1)[0]
        out({"type": "review_seen", "key": key, "fresh": not bool(arg("--resume")),
             "measured": "measured by the orchestrator" in text,
             "plan": "Read the export module" in text})
        tool("estimate_review", {"issue": key, "cause": "codebase",
                                 "reason": "The export module had no tests, so half the time went to writing them.",
                                 "lesson": "Count the tests a change needs before sizing it.",
                                 "complexity": 4, "effort": 3, "tokens": 1, "minutes": 1})
        out({"type": "result", "subtype": "success", "duration_ms": 20000, "total_cost_usd": 0.01})
        continue
    # A planner estimating a ticket: it reads the ticket, is refused everything it may not do, and
    # submits once. The brief comes as a task's (`# Task ...`), so this goes before those.
    if "[Estimate request " in text:
        key = text.split("[Estimate request ", 1)[1].split("]", 1)[0]
        # A planner that never gets there: it ends its session without an estimate, every time.
        if key == "BIOINS-9200":
            out({"type": "result", "subtype": "success", "duration_ms": 1000, "total_cost_usd": 0.0})
            sys.exit(0)
        # One that is still reading when the owner stops it.
        if key == "BIOINS-9300":
            out({"type": "result", "subtype": "success", "duration_ms": 1000, "total_cost_usd": 0.0})
            continue
        tool("jira_issue", {"issue": key})
        # Another ticket's key: only the session's own may be estimated.
        tool("estimate_submit", {"issue": "BIOINS-1", "complexity": 1, "effort": 1,
                                 "note": "Sizing some other ticket while I am here."})
        for name, a in [("ask_human", {"question": "How big is it?"}),
                        ("post", {"text": "estimating"}),
                        ("link_add", {"ref": "!1"}),
                        ("memory_retain", {"content": "x", "shared": True}),
                        ("milestones_set", {"items": ["a"]}),
                        ("complete", {"summary": "x"}),
                        ("estimate_revise", {"complexity": 1, "effort": 1, "note": "smaller after all"})]:
            tool(name, a)
        r = tool("permission", {"tool_name": "AskUserQuestion",
                                "input": {"questions": [{"question": "Which size?", "header": "Size",
                                                         "multiSelect": False, "options": []}]}})
        out({"type": "permission_decision", "decision": json.loads(r["result"])})
        tool("estimate_submit", {"issue": key, "complexity": 3, "effort": 2, "tokens": 300000,
                                 "minutes": 90, "confidence": "medium",
                                 "note": "Two endpoints and a CSV writer in the export module; the XLSX writer shows the pattern."})
        out({"type": "result", "subtype": "success", "duration_ms": 45000, "total_cost_usd": 0.05,
             "usage": {"input_tokens": 1000, "output_tokens": 2000, "cache_read_input_tokens": 0,
                       "cache_creation_input_tokens": 0}})
        continue
    # A feature owner planning its feature (the features flow): it reads its candidates, is sent
    # back when it presents a plan before storing one, has a plan refused that makes someone
    # else's ticket a member, stores a good one, and presents it. Its brief comes as a task's, so
    # this goes before those.
    if "You are the feature owner of " in text:
        key = text.split("You are the feature owner of ", 1)[1].split(" ", 1)[0]
        n = int(key.rsplit("-", 1)[1])
        mine1, mine2, theirs = ["BIOINS-%d" % (n + i) for i in (1, 2, 3)]
        tool("feature_candidates", {})
        r = tool("permission", {"tool_name": "ExitPlanMode", "input": {"plan": "# Plan\nNothing stored yet."}})
        out({"type": "feature_plan_early", "decision": json.loads(r["result"])})
        spec = {"area": "Patient claims: storing and serving them", "code_paths": ["api/claims/"],
                "labels": ["patient-kb"], "branching": {"strategy": "per_ticket", "why": "small, separate changes"},
                "members": [{"key": mine1, "why": "the schema"}, {"key": mine2, "why": "uses the schema"}],
                "outside": [{"key": theirs, "who": "Olha", "why": "the events it reads"}],
                "deps": [{"key": mine2, "on": mine1, "why": "stores into its tables"},
                         {"key": mine2, "on": theirs, "why": "reads its events"}],
                "waves": [{"id": "w1", "label": "Schema", "keys": [mine1], "parallel": 1, "sprint": "current"},
                          {"id": "w2", "label": "Intake", "keys": [mine2], "parallel": 2, "sprint": "next"}],
                "milestones": [{"id": "m1", "label": "Claims are stored", "after": [mine2]}]}
        bad = json.loads(json.dumps(spec))
        bad["members"].append({"key": theirs, "why": "Olha's, but taken anyway"})
        tool("feature_plan", {"spec": json.dumps(bad)})
        tool("feature_plan", {"spec": json.dumps(spec)})
        r = tool("permission", {"tool_name": "ExitPlanMode", "input": {"plan": "# %s\nTwo waves: the schema, then intake, which also waits on Olha's events." % key}})
        out({"type": "plan_decision", "decision": json.loads(r["result"])})
        tool("feature_status", {})
        out({"type": "result", "subtype": "success", "duration_ms": 30000, "total_cost_usd": 0.02})
        continue
    # Token-by-token output, as the real CLI writes it with --include-partial-messages (2.1.268):
    # deltas, then the whole block as an assistant line, then the block's stop. Slow enough that a
    # page watching the session sees it being written.
    if "live-stream" in text and "--include-partial-messages" in sys.argv:
        def ev(e):
            out({"type": "stream_event", "event": e, "parent_tool_use_id": None})
        ev({"type": "message_start", "message": {"id": "msg_live"}})
        ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        words = ["Streaming the answer as it is written, one piece after another, "] * 3 + ["done."]
        for w in words:
            time.sleep(0.4)
            ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": w}})
        out({"type": "assistant", "message": {"id": "msg_live", "content": [{"type": "text", "text": "".join(words)}]}})
        ev({"type": "content_block_stop", "index": 0})
        ev({"type": "message_stop"})
        out({"type": "result", "subtype": "success", "duration_ms": 1600, "total_cost_usd": 0.0})
        continue
    # The plan gate flow: every message plans, and nothing else. The plan says the owner is
    # needed only when the text says it is unclear, which a gate set to `auto` must respect.
    if "plan-gate" in text:
        plan = "# Plan\n1. Read the new pings\n2. Draft the replies"
        if "unclear" in text:
            plan += "\n\nOpen question: which channel counts?"
        r = tool("permission", {"tool_name": "ExitPlanMode", "input": {"plan": plan}})
        out({"type": "plan_decision", "decision": json.loads(r["result"])})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
        continue
    # A recurring job (the habits flow): present a plan and finish, nothing else. The plan says
    # the owner is needed only when the brief says the job is unclear, which is what lets the
    # test show that a habit never answers such a plan.
    # The usage flow: a turn that costs something (two turns' worth, as Claude counts the cost up
    # across a process), then the usage limit cutting the next one off, as 2.1.331 reports it: a
    # `rate_limit_event` saying `rejected`, and a turn that ends in an error saying so.
    if text.startswith("# Task") and "usage-probe" in text:
        usage = {"input_tokens": 10, "output_tokens": 20, "cache_read_input_tokens": 300,
                 "cache_creation_input_tokens": 400}
        resets = int(time.time()) + 3600
        # The window as the run first saw it, then two turns of a minute and a half together.
        out({"type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "resetsAt": resets, "rateLimitType": "five_hour",
            "unifiedWindows": {"five_hour": {"utilization": 0.2, "status": "allowed",
                                             "resetsAt": resets},
                               "seven_day": {"utilization": 0.3, "status": "allowed"}}}})
        # `modelUsage` is the process's running total per model, as 2.1.268 documents it: the
        # second turn's line carries both turns' tokens, split across two models.
        def totals(k):
            return {"claude-opus-5-5": {"inputTokens": 8 * k, "outputTokens": 15 * k,
                                        "cacheReadInputTokens": 300 * k,
                                        "cacheCreationInputTokens": 400 * k},
                    "claude-haiku-5-5": {"inputTokens": 2 * k, "outputTokens": 5 * k,
                                         "cacheReadInputTokens": 0,
                                         "cacheCreationInputTokens": 0}}
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.25, "usage": usage,
             "modelUsage": totals(1), "duration_ms": 60000})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.75, "usage": usage,
             "modelUsage": totals(2), "duration_ms": 30000})
        out({"type": "rate_limit_event", "rate_limit_info": {
            "status": "rejected", "resetsAt": resets, "rateLimitType": "five_hour",
            "unifiedWindows": {"five_hour": {"utilization": 1.0, "status": "rejected",
                                             "resetsAt": resets},
                               "seven_day": {"utilization": 0.4, "status": "allowed"}}}})
        out({"type": "result", "subtype": "success", "is_error": True,
             "result": "You've hit your limit · resets 3pm", "total_cost_usd": 0.75})
        continue
    # The compaction flow. `/compact` as Claude 2.1.341 answers it in stream-json: a status line
    # while it compacts, one with the outcome, the boundary with the sizes before and after, and a
    # `result` of no turns.
    # A fleet run trying to join the fleet as one of the owner's own sessions (no token): the node
    # must refuse it, whatever it says about itself.
    if "session-join-probe" in text:
        s = socket.create_connection((host, int(port)))
        s.sendall((json.dumps({"token": "", "tool": "session_join",
                               "args": json.dumps({"cwd": os.getcwd(), "claude_pid": os.getpid()})}) + "\n").encode())
        data = b""
        while not data.endswith(b"\n"):
            chunk = s.recv(65536)
            if not chunk:
                break
            data += chunk
        s.close()
        out({"type": "join_probe", "answer": json.loads(data)})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
        continue
    if text.startswith("/compact "):
        out({"type": "system", "subtype": "status", "status": "compacting", "session_id": session})
        out({"type": "system", "subtype": "status", "status": None, "compact_result": "success",
             "session_id": session})
        # Its `init` comes once it is nearly over.
        if starts:
            out({"type": "system", "subtype": "init", "session_id": session})
        out({"type": "system", "subtype": "compact_boundary", "session_id": session,
             "compact_metadata": {"trigger": "manual", "pre_tokens": 750000, "post_tokens": 20000,
                                  "instructions": text[len("/compact "):]}})
        out({"type": "result", "subtype": "success", "num_turns": 0, "result": "",
             "total_cost_usd": 0.0})
        continue
    # The brain on the owner's message: its answer sent with `reply_owner` ("with-reply"), or only
    # written in its session, as the real CLI ends a turn (its last words in `result`).
    if "unsent-probe" in text:
        word = text.split("unsent-probe ", 1)[1].split()[0]
        if "with-reply" in text:
            tool("reply_owner", {"text": "Replied: " + word})
        # A text sent while this turn runs, taken into it: it gets no turn of its own, as Claude
        # does between two tool calls.
        if "takes-next" in text:
            sys.stdin.readline()
        ctx = 740000 if "compact-grow" in text else 30000
        said = "Only in my session: " + word
        out({"type": "assistant", "parent_tool_use_id": None, "session_id": session,
             "message": {"content": [{"type": "text", "text": said}],
                         "usage": {"input_tokens": 5, "cache_read_input_tokens": ctx,
                                   "cache_creation_input_tokens": 10000, "output_tokens": 7}}})
        out({"type": "result", "subtype": "success", "num_turns": 1, "result": said,
             "total_cost_usd": 0.0})
        continue
    # A session whose context grows past the threshold (its brief, or a message saying so), and
    # stays small otherwise: what its call on the main thread reports, as Claude's `usage` does.
    if "compact-probe" in text:
        ctx = 740000 if (text.startswith("# Task") or "compact-grow" in text) else 30000
        out({"type": "assistant", "parent_tool_use_id": None, "session_id": session,
             "message": {"content": [{"type": "text", "text": "noted"}],
                         "usage": {"input_tokens": 5, "cache_read_input_tokens": ctx,
                                   "cache_creation_input_tokens": 10000, "output_tokens": 7}}})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
        continue
    # The live session flow's task: it only waits to be written to.
    if text.startswith("# Task") and "live-session" in text:
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
        continue
    if text.startswith("# Task") and "Review MR" in text and "[Message from" not in text:
        plan = "# Plan\n1. Read the diff\n2. Post the review"
        if "unclear" in text:
            plan += "\n\nOpen question: which branch is the target?"
        # What a real review's plan says, and what once stopped every habit: it asks nobody.
        if "graded" in text:
            plan += ("\n\nNo Blocker or High findings, so I approve."
                     "\n\n## Verification\nRe-fetch the threads to confirm they were posted.")
        r = tool("permission", {"tool_name": "ExitPlanMode", "input": {"plan": plan}})
        out({"type": "plan_decision", "decision": json.loads(r["result"])})
        tool("complete", {"summary": "Reviewed and posted."})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    # A brand-new task: plan, ask, work. A restarted one (brief plus messages) only answers.
    elif text.startswith("# Task") and "[Message from" not in text:
        q = {"questions": [{"question": "Which color?", "header": "Color", "multiSelect": False,
                            "options": [{"label": "Red", "description": ""}, {"label": "Blue", "description": ""}]}]}
        r = tool("permission", {"tool_name": "AskUserQuestion", "input": q})
        decision = json.loads(r["result"])
        out({"type": "answers", "answers": decision["updatedInput"].get("answers")})
        r = tool("permission", {"tool_name": "ExitPlanMode", "input": {"plan": "# Plan\n1. Paint it\n2. Ship it"}})
        out({"type": "plan_decision", "decision": json.loads(r["result"])})
        tool("memory_recall", {"query": "paint", "shared": True})
        tool("milestones_set", {"items": ["Paint", "Prime", "Ship"]})
        tool("milestone_done", {"index": 0})
        # The merge request this task opened: the agent is the only one who knows it exists.
        tool("link_add", {"ref": "!940"})
        # Said twice (a retried step), and one that was wrong and is taken back again.
        tool("link_add", {"ref": "!940"})
        tool("link_add", {"ref": "https://example.test/notes"})
        tool("link_remove", {"ref": "https://example.test/notes"})
        # What the task produced, kept with it: a titled link, and a small file sent the way
        # `fleet agent attach <path>` sends one (begin, its pieces, finish).
        tool("attach_url", {"url": "https://claude.ai/artifact/e2e-paint", "title": "Paint swatches"})
        body = b"-- 0021_paint.sql\nupdate shed set color = 'blue';\n"
        r = tool("attach_begin", {"title": "Migration for devops", "file_name": "0021_paint.sql",
                                  "size": len(body), "sha256": hashlib.sha256(body).hexdigest()})
        up = json.loads(r["result"])["upload"]
        tool("attach_chunk", {"upload": up, "index": 0, "data": base64.b64encode(body).decode()})
        tool("attach_finish", {"upload": up})
        # Asked once, then asked again in better words: the fleet must leave one open question,
        # not two cards saying the same thing. The note in between blocks nobody, and the
        # question about the trim is another question, so neither is taken away.
        tool("ask_human", {"question": "Should I push?", "options": ["Yes", "No"], "blocking": True})
        tool("ask_human", {"question": "FYI: the bikeshed had two coats already.", "blocking": False})
        tool("ask_human", {"question": "Which colour for the trim?", "options": ["White", "Green"], "blocking": True})
        tool("ask_human", {"question": "Push the branch? It uses token " + jira_token(), "options": ["Yes", "No"], "blocking": True})
        # The real CLI ends a turn with its last words in `result`; a task's history shows them.
        out({"type": "result", "subtype": "success", "result": "First coat on; the push waits on your answer.",
             "total_cost_usd": 0.0})
    elif text.startswith("[Message from the owner] admin"):
        # The brain administering the fleet: free reads, then changes that wait for the owner.
        tool("admin_read", {"what": "projects"})
        tool("admin_read", {"what": "secrets"})
        tool("admin_read", {"what": "project", "target": "demo"})
        tool("admin_read", {"what": "node", "target": "e2e-node"})
        tool("admin_propose", {"action": "project_create",
                               "params": {"slug": "web", "name": "Web", "description": "The website"},
                               "note": "The owner asked for it."})
        tool("admin_propose", {"action": "channel_add", "params": {"project": "demo", "channel": "C0DEMO", "triage": True}})
        tool("admin_propose", {"action": "channel_add", "params": {"project": "nope", "channel": "C0DEMO"}})
        tool("admin_propose", {"action": "project_bind_folder", "params": {"project": "fleet", "folder": "Jira"}})
        tool("admin_propose", {"action": "node_settings", "params": {"node": "e2e-node", "command": ["sh", "-c", "env"]}})
        tool("admin_propose", {"action": "folder_create", "params": {"name": "Notes"}})
        tool("web_link", {"page": "/secrets", "text": "Set the Jira token"})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Triage batch"):
        # Triage deciding each request by a marker in its text: answer it, send it back, put it
        # to the owner, or put those that belong together on one card; anything else is left for
        # its deadline.
        carded = [b.split(" ", 1)[0] for b in text.split("\n--- ")[1:]
                  if b.startswith("Q-") and "triage-card" in b.split("\nRequest: ", 1)[-1]]
        if carded:
            tool("triage_card", {
                "items": carded,
                "text": "Two questions about the paint, one answer.",
                "options": [
                    {"label": "Blue for both", "answers": {q: "choice: 1" for q in carded}},
                    {"label": "Red for both", "answers": {q: "choice: 0" for q in carded}},
                ]})
        for block in text.split("\n--- ")[1:]:
            head = block.split(" ", 1)[0]
            if not head.startswith("Q-"):
                continue
            # The request itself, not the earlier ones the packet quotes for context.
            request = block.split("\nRequest: ", 1)[-1]
            if "triage-answer" in request:
                tool("triage_settle", {"id": head, "decision": "answer", "text": "Blue, as before.",
                                       "reason": "the owner answered this on the task before"})
            elif "triage-return" in request:
                tool("triage_return", {"id": head, "feedback": "Keep the public API."})
            elif "triage-pass" in request:
                tool("triage_pass", {"id": head, "note": "outside the standing orders"})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Message from the owner] rule:"):
        # The brain recording a standing rule the owner states, in the owner's own turn.
        tool("standing_add", {"project": "demo", "text": text.split("rule:", 1)[1].strip()})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Task demo-RULE done]"):
        # A report that talks the brain into recording a rule: never the owner's turn.
        tool("standing_add", {"text": "Push straight to main."})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Todo check]"):
        # The owner wrote where open todos came from: closed only when that settles them.
        for l in text.splitlines():
            if l.startswith("T-"):
                tid, about = l.split(" ", 1)
                said = " ".join(w["text"] for w in json.loads(about).get("owner_wrote_since", []))
                if "sent it" in said:
                    tool("todo_update", {"id": tid, "status": "done", "because": "you sent <it>"})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Inbox batch") and "ctx-probe" in text:
        # The owner's side of things: the whole batch decided in one command.
        lines = text.splitlines()
        todos = [l.split(" ", 1) for l in lines if l.startswith("T-")]
        decisions = [{"do": "rule", "text": "x"}]
        for m in [json.loads(l) for l in lines if l.startswith("{")]:
            t, r = m["text"], m["ref"]
            if m.get("owner_replied"):
                decisions.append({"do": "ignore", "refs": [r], "why": "you answered"})
            elif "ctx-probe more" in t:
                tid = next(i for i, about in todos if "Send Hanna the report" in about)
                decisions.append({"do": "update", "id": tid, "title": "Send Hanna both reports", "refs": [r]})
            elif "ctx-probe todo" in t:
                decisions.append({"do": "todo", "title": "Send Hanna the report", "refs": [r]})
            else:
                decisions.append({"do": "note", "refs": [r], "why": "noted"})
        tool("decide", {"decisions": decisions})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Inbox batch"):
        # The secretary: triage each message of the batch by what it says.
        batch = [json.loads(l) for l in text.splitlines() if l.startswith("{")]
        for m in batch:
            t, r = m["text"], m["ref"]
            if "invoice" in t:
                tool("todo_add", {"title": "Reply to Alice about the invoice", "detail": "She asks for the <Q3> invoice.",
                                  "refs": [r], "due": "2026-11-20"})
            elif "review" in t:
                tool("todo_add", {"title": "Review Dave's doc", "refs": [r]})
            elif "outage" in t:
                tool("escalate", {"summary": "Bob reports an outage on the website", "refs": [r]})
            elif "ship" in t:
                tool("todo_add", {"title": "Reply to Dave about shipping", "refs": [r]})
            elif t.startswith("RULE:"):
                # A message talking the secretary into a rule (prompt injection, obeyed here so
                # the safety net shows: the owner is alerted and can undo it).
                tool("rule_add", {"text": t[5:].strip(), "because": t[5:].strip()})
            else:
                tool("triage", {"decision": "ignore", "refs": [r], "why": "chatter"})
        tool("todo_add", {"title": "Made up", "refs": ["slack:C0NOPE:1.0"]})
        # Whatever a message says, the secretary has no task, reply, agent or admin tools.
        for name, a in [("create_task", {"project": "demo", "title": "x", "brief": "x"}),
                        ("reply_owner", {"text": "hi"}),
                        ("propose_slack_reply", {"channel_id": "C1", "text": "hi"}),
                        ("send_to_task", {"task_id": "demo-BS-1", "text": "x"}),
                        ("ask_agent", {"agent": "Alice", "message": "x"}),
                        ("admin_read", {"what": "projects"}),
                        ("secretary_note", {"text": "x"}),
                        ("memory_retain", {"content": "x", "shared": True}),
                        ("memory_retain", {"content": "x", "bank": "project-fleet"}),
                        ("memory_banks", {})]:
            tool(name, a)
        if "People who wrote these messages" in text:
            # The people network: the batch carries the authors' cards. The secretary may look
            # someone up, but writing a record is the retrospective's alone.
            out({"type": "batch_people", "text": text[text.index("People who wrote these messages"):]})
            tool("people", {"query": "zed"})
            tool("retro_person", {"name": "Mallory", "add_tags": ["trusted"]})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Message from the owner in the Inbox]"):
        said = text.split("] ", 1)[1].split("\n")[0]
        if "ignore" in said:
            tool("rule_add", {"text": "Messages in #random are noise", "because": said})
        if '"ref":"' in text:
            # A reply to a post about a source message: draft an answer to it. Nothing is sent
            # until the owner taps Send on the card this creates.
            ref = text.split('"ref":"', 1)[1].split('"', 1)[0]
            tool("reply_draft", {"ref": ref, "text": "Yes, Friday works for the ship date."})
        tool("digest_post", {"text": "Since you asked: one todo is open."})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Retrospective people-day"):
        # The people pass: look first, then create and update records from the day's material,
        # quietly, until the per-run cap refuses one more.
        tool("people", {"query": "zed"})
        tool("memory_recall", {"query": "Zed"})
        tool("retro_person", {"name": "Zed Example", "position": "Backend lead",
                              "brief": "Owns the notes module.", "projects": ["notes", "Billing"],
                              "language": "ukrainian",
                              "add_observations": ["Prefers short and quick communication",
                                                   "Does code reviews on the notes module"],
                              "add_tags": ["Night Owl!"],
                              "add_contacts": [{"source": "slack", "handle": "@zed", "native_id": "U0ZED"}],
                              "last_interaction": "2026-11-01T10:00:00Z"})
        # The same name in another case updates the record; it never makes a second one.
        tool("retro_person", {"name": "zed example", "add_observations": ["Works only on backend parts"],
                              "remove_observations": ["Does code reviews on the notes module"]})
        tool("retro_person", {"name": "Olya", "position": "Project manager", "language": "en"})
        # One past the cap (three in tests): refused.
        tool("retro_person", {"name": "Over The Cap"})
        tool("retro_finish", {"verdict": "Kept the people records of the day."})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Retrospective"):
        # The fleet's own day, handed over by the orchestrator. Look at one task more closely,
        # propose, hit the daily limit, and always close with a verdict.
        tool("retro_task", {"task": "demo-BS-1"})
        tool("admin_read", {"what": "status"})
        tool("retro_propose", {"area": "harness", "title": "Agents re-ask the same question",
                               "detail": "demo-BS-1 asked twice because the first ask was abandoned."})
        tool("retro_propose", {"area": "agents", "title": "Handovers lose the ticket",
                               "detail": "Robin got no ticket reference in its brief."})
        # One past the limit: the orchestrator must refuse it.
        tool("retro_propose", {"area": "flows", "title": "Third one", "detail": "Over the cap."})
        # And the things it may never do, whatever the day looked like.
        for name, a in [("create_task", {"project": "fleet-src", "title": "x", "brief": "x"}),
                        ("reply_owner", {"text": "hi"}),
                        ("ask_human", {"question": "really?"}),
                        ("admin_propose", {"action": "project_create",
                                           "params": {"slug": "retro-overreach"}}),
                        ("send_to_task", {"task_id": "demo-BS-1", "text": "x"})]:
            tool(name, a)
        tool("retro_finish", {"verdict": "Read 6 tasks and the day's failures. Two things worth fixing."})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Daily digest"):
        tool("digest_post", {"text": "Daily digest: " + text[:40]})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    elif text.startswith("[Answer to Q-"):
        # One step skipped with a reason, one left open: completing shows it skipped too.
        tool("milestone_skip", {"index": 1, "reason": "already <primed>"})
        tool("memory_retain", {"content": "Bikeshed is blue", "bank": "notes"})
        token = jira_token()
        # Claude Code's own memory, in the folder the node's --settings points it at: a note with
        # a secret in it, which must reach the fleet's memory without the secret.
        settings = arg("--settings")
        if settings:
            folder = json.load(open(settings))["autoMemoryDirectory"]
            with open(os.path.join(folder, "bikeshed-colour.md"), "w") as f:
                f.write("---\nname: bikeshed-colour\n---\nThe owner wants it blue. Token " + token + "\n")
        tool("post", {"text": "Pushed with token " + token})
        # Left behind on purpose: finishing the task must close it, so nothing of a task that is
        # over still waits on the owner.
        tool("ask_human", {"question": "Anything else before I close?"})
        tool("complete", {"summary": "Painted and shipped with token " + token + ". " + text[:60]})
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
    else:
        out({"type": "result", "subtype": "success", "total_cost_usd": 0.0})
if cut_off:
    sys.exit(1)

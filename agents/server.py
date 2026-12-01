#!/usr/bin/env python3
"""Streams what the live Claude Code and Codex sessions on this machine are doing, over SSE.

Claude Code: reads <config>/sessions/<pid>.json (who is alive) and tails the .jsonl
transcripts (what each one is doing), subagents included. Config dirs are ~/.claude,
any ~/.claude-* and $CLAUDE_CONFIG_DIR.

Codex: a thread is alive while a codex process (the TUI or an app-server) holds its
rollout-*.jsonl open, which /proc/<pid>/fd shows; the rollout is tailed the same way.

Standard library only; reads only the new bytes of each file.
"""
import glob
import json
import os
import queue
import re
import threading
import time
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOME = os.path.expanduser("~")
CONFIG_DIRS = sorted({os.path.realpath(d) for d in [os.path.join(HOME, ".claude"), os.environ.get("CLAUDE_CONFIG_DIR", "")]
                      + glob.glob(os.path.join(HOME, ".claude-*")) if d and os.path.isdir(os.path.join(d, "sessions"))})
PORT = int(os.environ.get("AGENTS_PORT", "47321"))
HERE = os.path.dirname(os.path.abspath(__file__))
MAX_EVENTS = 500          # events kept per session (for the snapshot)
INITIAL_BYTES = 4 << 20   # on discovering a transcript, read only its tail
DEAD_TTL = 60             # a finished session is kept 1 min (the views hide it after 10 s idle)
POLL_S = 1.0
PROC = os.path.isdir("/proc")
CLK_TCK = os.sysconf("SC_CLK_TCK") if PROC else 100
PAGE = os.sysconf("SC_PAGE_SIZE") if PROC else 4096

lock = threading.Lock()
plants = {}   # sessionId -> dict
clients = []  # one queue.Queue per SSE client


def pid_alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def ts_ms(s):
    try:
        return int(datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() * 1000)
    except Exception:
        return int(time.time() * 1000)


def describe(name, inp):
    if not isinstance(inp, dict):
        return name
    for k in ("description", "prompt"):
        v = inp.get(k)
        if isinstance(v, str) and v.strip():
            return v.strip().splitlines()[0][:80]
    for k in ("file_path", "path", "notebook_path"):
        v = inp.get(k)
        if isinstance(v, str) and v:
            return f"{name} {os.path.basename(v)}"
    for k in ("command", "pattern", "query", "url", "skill"):
        v = inp.get(k)
        if isinstance(v, str) and v:
            return f"{name}: {v.strip().splitlines()[0][:60]}"
    return name


# ---- action: what a tool call does, as an icon key the views draw ----
# Bash is most of the calls, so commands are split into segments and each segment is
# classified by the program it runs; the most specific segment wins (lower rank).
HEREDOC = re.compile(r"<<-?\s*['\"]?(\w+)['\"]?[^\n]*\n.*?\n\s*\1\s*(?=\n|$)", re.S)
QUOTED = re.compile(r'"(?:\\.|[^"\\])*"|\'[^\']*\'')  # strings are arguments, not commands
SEG_SPLIT = re.compile(r"&&|\|\||[;|\n]|\$\(|`")
PREFIX = {"sudo", "env", "time", "timeout", "nice", "nohup", "exec", "command", "xargs", "stdbuf", "then", "do", "else", "!"}
WRAPPERS = {"rtk": {"proxy"}}  # programs that run the command after them (rtk git status, rtk proxy nl x)
TESTS = re.compile(r"^(vitest|jest|pytest|mocha|playwright|cypress)$")
BUILD = re.compile(r"^(tsc|eslint|prettier|biome|clippy|ruff|mypy|make|cmake|ninja|gradle|mvn|webpack|vite|esbuild|rollup|next)$")
RUNNERS = {"npx", "pnpx", "bunx"}
PKG = {"npm", "pnpm", "yarn", "bun"}


def _words(seg):
    w = seg.strip().lstrip("({").split()
    while w and (w[0] in PREFIX or re.match(r"^[A-Za-z_]\w*=", w[0]) or (w[0].startswith("-") and len(w) > 1)
                 or (w[0].isdigit() and len(w) > 1)):
        w = w[1:]
    if w:
        w[0] = os.path.basename(w[0])
    if len(w) > 1 and w[0] in WRAPPERS:
        w = w[2:] if len(w) > 2 and w[1] in WRAPPERS[w[0]] else w[1:]
        return _words(" ".join(w))
    return w


def _shell_seg(w, writes=False):
    """(rank, action) for one command segment, or None. writes: a heredoc in the command writes files."""
    if not w:
        return None
    p = w[0]
    rest = [x for x in w[1:] if not x.startswith("-")]
    a1 = rest[0] if rest else ""
    a2 = rest[1] if len(rest) > 1 else ""
    if p == "git":
        # skip "-C dir" / "-c k=v" before the subcommand
        i = 1
        while i < len(w) and w[i].startswith("-"):
            i += 2 if w[i] in ("-C", "-c") else 1
        sub = w[i] if i < len(w) else ""
        if sub == "commit":
            return 0, "git-commit"
        if sub == "push":
            return 0, "git-push"
        if sub in ("merge", "rebase", "cherry-pick", "pull"):
            return 1, "git-merge"
        return 4, "git"
    if p == "gh":
        if a1 == "pr" and a2 in ("create", "merge", "edit", "ready", "comment", "review", "close"):
            return 0, "pull-request"
        if a1 in ("run", "workflow") or (a1 == "pr" and a2 == "checks"):
            return 2, "ci"
        return 3, "github"
    if p in ("docker", "docker-compose", "podman", "kubectl"):
        return 2, "docker"
    if p in ("aws", "cdk", "gcloud", "az", "terraform", "sam", "vercel", "fly", "wrangler"):
        return 2, "cloud"
    if p in ("psql", "mysql", "sqlite3", "mongosh", "mongo", "redis-cli"):
        return 2, "database"
    runner = p in RUNNERS or (p in PKG and a1 in ("exec", "dlx", "x"))
    tool = (a2 if p in PKG and runner else a1) if runner else p
    if TESTS.match(tool) or tool == "test" or (p in PKG and a1 in ("test", "t")) \
            or (p in PKG and a1 == "run" and a2.startswith(("test", "e2e"))) \
            or (p in ("cargo", "go", "deno", "bun") and a1 == "test"):
        return 1, "test"
    if BUILD.match(tool) or (p in PKG and (a1 in ("check", "typecheck", "lint", "build")
                                           or (a1 == "run" and a2.startswith(("build", "lint", "check", "typecheck", "format"))))) \
            or (p == "cargo" and a1 in ("build", "check", "clippy", "fmt")) or (p == "go" and a1 in ("build", "vet")):
        return 2, "build"
    if (p in PKG and a1 in ("install", "i", "add", "ci", "remove", "update", "upgrade")) or (p in PKG and not a1) \
            or (p in ("pip", "pip3", "uv", "poetry", "apt", "apt-get", "brew", "snap") and a1 in ("install", "add", "sync", "remove", "upgrade")) \
            or (p == "cargo" and a1 in ("add", "install", "update")):
        return 2, "package"
    if p in ("curl", "wget", "http", "xh"):
        return 3, "download"
    if p.startswith("python") or p in ("uv", "poetry", "pip", "pip3"):
        return 5, "edit" if writes else "python"
    if p in ("node", "tsx", "ts-node", "deno", "bun") or p in PKG or runner:
        return 5, "edit" if writes and p in ("node", "tsx", "deno", "bun") else "node"
    if p in ("cargo", "rustc"):
        return 5, "rust"
    if p in ("grep", "rg", "ag", "find", "fd", "locate", "jq"):
        return 6, "search"
    if p in ("cat", "head", "tail", "less", "ls", "tree", "wc", "stat", "file", "sed", "awk", "diff", "nl"):
        return 7, "read"
    if p in ("rm", "rmdir", "trash"):
        return 6, "delete"
    if p in ("mkdir", "cp", "mv", "touch", "ln", "tar", "unzip", "zip"):
        return 7, "files"
    if p in ("sleep", "wait"):
        return 8, "wait"
    if p in ("kill", "pkill", "killall"):
        return 6, "stop"
    return None


WRITES = re.compile(r"\.write\(|write_text\(|writeFileSync\(|writeFile\(")


def shell_action(cmd):
    cmd = cmd or ""
    # a script fed through a heredoc that writes files is an edit (python3 - <<'EOF' ... open(p, "w"))
    writes = any(WRITES.search(m.group(0)) for m in HEREDOC.finditer(cmd))
    cmd = QUOTED.sub("''", HEREDOC.sub("\n", cmd))
    best = None
    for seg in SEG_SPLIT.split(cmd):
        r = _shell_seg(_words(seg), writes)
        if r and (best is None or r[0] < best[0]):
            best = r
    return best[1] if best else "terminal"


MCP_BRANDS = (("asana", "asana"), ("sheets", "sheets"), ("drive", "drive"), ("elevenlabs", "elevenlabs"),
              ("mongo", "mongodb"), ("github", "github"), ("postgres", "database"), ("supabase", "database"))


def action(name, inp):
    inp = inp if isinstance(inp, dict) else {}
    n = name.lower()
    if n == "bash" or n == "powershell":
        return shell_action(inp.get("command"))
    simple = {
        "read": "read", "notebookread": "read", "grep": "search", "glob": "search", "ls": "search",
        "edit": "edit", "multiedit": "edit", "notebookedit": "edit", "write": "write",
        "websearch": "web", "webfetch": "download", "agent": "agent", "task": "agent", "workflow": "workflow",
        "sendmessage": "message", "listagents": "agent", "toolsearch": "tools", "skill": "skill",
        "monitor": "wait", "taskstop": "stop", "todowrite": "todo", "askuserquestion": "question",
        "enterplanmode": "plan", "exitplanmode": "plan", "artifact": "artifact", "structuredoutput": "message",
    }
    if n in simple:
        return simple[n]
    if n.startswith("mcp__"):
        server, _, tool = n[5:].partition("__")
        if "delegate_task" in tool or "thread_launch" in tool or "create_threads" in tool:
            return "agent"
        if "pull_request" in tool:
            return "pull-request"
        if tool.startswith("preview_act"):
            return "click"
        if tool.startswith(("preview_", "html_", "device_")) or "_preview_" in tool:
            return "browser"
        if "background_wait" in tool or tool.endswith("_wait"):
            return "wait"
        for key, act in MCP_BRANDS:
            if key in server:
                return act
        return "plug"
    return "tool"


def parse(d, agent):
    """One transcript line -> a list of compact events."""
    t = d.get("type")
    m = d.get("message")
    if t not in ("assistant", "user") or not isinstance(m, dict):
        return []
    tms = ts_ms(d.get("timestamp", ""))
    out = []
    content = m.get("content")
    if t == "assistant":
        for c in content if isinstance(content, list) else []:
            if not isinstance(c, dict):
                continue
            if c.get("type") == "tool_use":
                name = c.get("name", "?")
                out.append({"t": tms, "k": "tool", "tool": name, "d": describe(name, c.get("input")),
                            "act": action(name, c.get("input")), "a": agent})
            elif c.get("type") == "text" and (c.get("text") or "").strip():
                out.append({"t": tms, "k": "text", "a": agent})
    else:
        if d.get("isMeta") or d.get("isCompactSummary"):
            return []
        if isinstance(content, str):
            if content.strip() and not content.lstrip().startswith("<"):
                out.append({"t": tms, "k": "prompt", "a": agent})
        elif isinstance(content, list):
            results = [c for c in content if isinstance(c, dict) and c.get("type") == "tool_result"]
            if results:
                for r in results:
                    if r.get("is_error"):
                        out.append({"t": tms, "k": "err", "a": agent})
            elif any(isinstance(c, dict) and c.get("type") == "text"
                     and not (c.get("text") or "").lstrip().startswith("<") for c in content):
                out.append({"t": tms, "k": "prompt", "a": agent})
    return out


class Tail:
    def __init__(self, path, agent):
        self.path, self.agent = path, agent
        self.off, self.buf, self.size = None, b"", -1
        self.model = self.effort = None
        self.first = self.last = None
        self.busy = False  # the agent has not finished its turn (waiting on the model or a tool)
        self.meta = {}
        if agent:  # subagent: description and type live in agent-<id>.meta.json
            try:
                with open(path[:-6] + ".meta.json") as f:
                    m = json.load(f)
                self.meta = {"desc": m.get("description"), "type": m.get("agentType"),
                             "phase": m.get("workflowPhase")}
                self.model = m.get("model") or m.get("pickedEffortModel")
            except Exception:
                pass

    def info(self):
        return {"model": self.model, "effort": self.effort, "first": self.first, "last": self.last,
                "busy": self.busy, **self.meta}

    def read_new(self):
        try:
            size = os.path.getsize(self.path)
        except OSError:
            return []
        if size == self.size:
            return []
        skip_first = False
        if self.off is None:
            self.off = max(0, size - INITIAL_BYTES)
            skip_first = self.off > 0
        if size < self.off:  # truncated or rewritten
            self.off, self.buf = 0, b""
        with open(self.path, "rb") as f:
            f.seek(self.off)
            data = f.read(size - self.off)
        self.off += len(data)
        self.size = size
        lines = (self.buf + data).split(b"\n")
        self.buf = lines.pop()
        if skip_first and lines:
            lines.pop(0)
        evs = []
        for line in lines:
            if not line.strip():
                continue
            try:
                d = json.loads(line)
            except Exception:
                continue
            try:
                evs.extend(self.consume(d))
            except Exception:
                continue
        return evs

    def consume(self, d):
        """One transcript record -> events; also tracks model, effort, busy and first/last."""
        if d.get("type") == "assistant":
            m = d.get("message")
            model = m.get("model") if isinstance(m, dict) else None
            if model and not model.startswith("<"):
                self.model = model
            if d.get("effort"):
                self.effort = d["effort"]
            # the turn goes on only after a tool call; StructuredOutput is how workflow agents finish
            if isinstance(m, dict) and m.get("stop_reason"):
                tools = [c.get("name") for c in m.get("content") or [] if isinstance(c, dict) and c.get("type") == "tool_use"]
                self.busy = m["stop_reason"] == "tool_use" and "StructuredOutput" not in tools
        elif d.get("type") == "user" and not d.get("isMeta"):
            c = (d.get("message") or {}).get("content")
            if not (isinstance(c, list) and any(isinstance(x, dict) and x.get("type") == "tool_result" for x in c)):
                self.busy = True  # a new prompt (or a resumed agent)
        ts = d.get("timestamp")
        if ts and d.get("type") in ("assistant", "user"):
            self.seen(ts_ms(ts))
        return parse(d, self.agent)

    def seen(self, tms):
        if self.first is None:
            self.first = tms
        self.last = tms


# ---- Codex: rollout-*.jsonl records -> the same compact events ----
# Codex names its tools differently; each call is reported under the Claude Code tool name
# with the same meaning, so the views classify both alike.
CODEX_TOOLS = {"apply_patch": "Edit", "update_plan": "TodoWrite", "spawn_agent": "Agent", "send_input": "SendMessage",
               "wait_agent": "Monitor", "wait": "Monitor", "close_agent": "TaskStop", "request_user_input": "AskUserQuestion",
               "web_search": "WebSearch", "view_image": "Read", "list_mcp_resources": "ListMcpResourcesTool",
               "read_mcp_resource": "ReadMcpResourceTool"}
# reported by their own item_completed records (with the command, the query or the path)
CODEX_ITEM_TOOLS = {"exec_command", "write_stdin", "shell", "local_shell", "container.exec", "web_search", "view_image"}
NESTED_TOOL = re.compile(r"\btools\.([A-Za-z_][\w$]*)\s*\(")
PATCH_FILE = re.compile(r"\*\*\* (?:Update|Add|Delete) File: ([^\n\"'\\]+)")
ROLLOUT_ID = re.compile(r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.jsonl$")


def codex_tool(name, raw, tms, agent):
    """An event for one Codex tool call; raw is its input or arguments, as text."""
    if name in CODEX_ITEM_TOOLS:
        return None
    if name.startswith("mcp__"):
        tool = name
    else:
        tool = CODEX_TOOLS.get(name, name)
    d = tool
    if tool == "Edit":
        files = [os.path.basename(f.strip()) for f in PATCH_FILE.findall(raw or "")]
        d = "Edit " + ", ".join(dict.fromkeys(files)) if files else "Edit"
    return {"t": tms, "k": "tool", "tool": tool, "d": d[:80], "act": action(tool, {}), "a": agent}


def codex_command(item):
    cmd = item.get("command")
    if isinstance(cmd, list):
        # ["/bin/zsh", "-lc", "<script>"]: the script is what ran
        cmd = cmd[-1] if len(cmd) >= 3 and cmd[-2] in ("-c", "-lc") else " ".join(map(str, cmd))
    return cmd if isinstance(cmd, str) else ""


def codex_text(content):
    for c in content if isinstance(content, list) else []:
        if isinstance(c, dict) and isinstance(c.get("text"), str) and c["text"].strip():
            return c["text"]
    return ""


def find_key(o, key, depth=0):
    if depth > 6:
        return None
    if isinstance(o, dict):
        if isinstance(o.get(key), str):
            return o[key]
        o = o.values()
    if isinstance(o, (list, tuple, type({}.values()))):
        for v in o:
            r = find_key(v, key, depth + 1)
            if r:
                return r
    return None


def codex_meta(path):
    """The session_meta payload: the rollout's first record."""
    try:
        with open(path, "rb") as f:
            d = json.loads(f.readline())
        if d.get("type") == "session_meta" and isinstance(d.get("payload"), dict):
            return d["payload"]
    except Exception:
        pass
    return {}


class CodexTail(Tail):
    def __init__(self, path, agent):
        super().__init__(path, None)
        self.agent = agent
        self.status_at = 0   # ms of the last start or end of a turn
        self.prompt = None   # first line of the first prompt, the name when the thread has none
        if agent:
            m = codex_meta(path)
            self.meta = {"desc": find_key(m.get("source"), "agent_nickname"), "type": find_key(m.get("source"), "agent_role")}

    def consume(self, d):
        t, p = d.get("type"), d.get("payload")
        if not isinstance(p, dict):
            return []
        tms = ts_ms(d.get("timestamp", ""))
        a = self.agent
        if t == "turn_context":
            self.model = p.get("model") or self.model
            st = (p.get("collaboration_mode") or {}).get("settings") or {}
            self.effort = p.get("effort") or st.get("reasoning_effort") or self.effort
            return []
        if t == "response_item":
            kind, name = p.get("type"), p.get("name") or ""
            if kind == "custom_tool_call" and name == "exec":
                # code mode: one JavaScript cell that calls tools.<name>(...) inside
                self.seen(tms)
                raw = p.get("input") or ""
                out = []
                for n in dict.fromkeys(NESTED_TOOL.findall(raw)):
                    ev = codex_tool(n, raw, tms, a)
                    if ev:
                        out.append(ev)
                return out
            if kind in ("custom_tool_call", "function_call"):
                self.seen(tms)
                ev = codex_tool(name, p.get("input") or p.get("arguments") or "", tms, a)
                return [ev] if ev else []
            return []
        if t != "event_msg":
            return []
        kind = p.get("type")
        if kind == "task_started":
            self.busy, self.status_at = True, tms
            self.seen(tms)
            return []
        if kind in ("task_complete", "turn_aborted"):
            self.busy, self.status_at = False, tms
            self.seen(tms)
            return []
        if kind != "item_completed" or not isinstance(p.get("item"), dict):
            return []
        it = p["item"]
        it_type = it.get("type")
        if it_type == "UserMessage":
            text = codex_text(it.get("content"))
            if not text.strip() or text.lstrip().startswith("<"):
                return []
            self.seen(tms)
            if self.prompt is None:
                self.prompt = text.strip().splitlines()[0][:60]
            return [{"t": tms, "k": "prompt", "a": a}]
        if it_type == "AgentMessage":
            self.seen(tms)
            return [{"t": tms, "k": "text", "a": a}]
        if it_type == "CommandExecution":
            self.seen(tms)
            cmd = codex_command(it)
            out = [{"t": tms, "k": "tool", "tool": "Bash", "d": describe("Bash", {"command": cmd}),
                    "act": shell_action(cmd), "a": a}]
            if it.get("exit_code") not in (0, None) or it.get("status") == "failed":
                out.append({"t": tms, "k": "err", "a": a})
            return out
        if it_type == "Extension" and it.get("kind") == "web.search":
            self.seen(tms)
            return [{"t": tms, "k": "tool", "tool": "WebSearch", "d": describe("WebSearch", {"query": it.get("query")}),
                     "act": "web", "a": a}]
        if it_type == "ImageView":
            self.seen(tms)
            return [{"t": tms, "k": "tool", "tool": "Read", "d": describe("Read", {"path": it.get("path")}),
                     "act": "read", "a": a}]
        return []


def codex_live(table):
    """rollout path -> pid of the codex process holding it open (the thread is alive)."""
    out = {}
    for pid, row in table.items():
        if not row[3].startswith(b"codex"):
            continue
        fd_dir = f"/proc/{pid}/fd"
        try:
            fds = os.listdir(fd_dir)
        except OSError:
            continue
        for fd in fds:
            try:
                target = os.readlink(os.path.join(fd_dir, fd))
            except OSError:
                continue
            if "/sessions/" in target and os.path.basename(target).startswith("rollout-") and target.endswith(".jsonl"):
                out[target] = pid
    return out


codex_names = {"mtime": None, "names": {}}


def codex_thread_names():
    """thread id -> name from session_index.jsonl, for the threads that have been named."""
    path = os.path.join(os.environ.get("CODEX_HOME") or os.path.join(HOME, ".codex"), "session_index.jsonl")
    try:
        mt = os.path.getmtime(path)
    except OSError:
        return {}
    if mt != codex_names["mtime"]:
        names = {}
        try:
            with open(path, errors="replace") as f:
                for line in f:
                    try:
                        d = json.loads(line)
                    except Exception:
                        continue
                    if d.get("id") and d.get("thread_name"):
                        names[d["id"]] = d["thread_name"]
        except OSError:
            pass
        codex_names.update(mtime=mt, names=names)
    return codex_names["names"]


def broadcast(msg):
    data = json.dumps(msg, ensure_ascii=False)
    for q in clients:
        q.put(data)


def public(p):
    return {k: p.get(k) for k in ("id", "src", "name", "cwd", "status", "statusAt", "alive", "started", "deadAt", "info", "stats")}


# ---- process stats: CPU and memory of each session's process tree (Linux /proc) ----
def proc_table():
    """pid -> (ppid, cpu ticks including reaped children, rss pages, command name)"""
    out = {}
    try:
        names = os.listdir("/proc")
    except OSError:
        return out
    for n in names:
        if not n.isdigit():
            continue
        try:
            with open(f"/proc/{n}/stat", "rb") as f:
                s = f.read()
        except OSError:
            continue
        r = s[s.rfind(b")") + 2:].split()
        try:
            out[int(n)] = (int(r[1]), int(r[11]) + int(r[12]) + int(r[13]) + int(r[14]), int(r[21]),
                           s[s.find(b"(") + 1:s.rfind(b")")])
        except (IndexError, ValueError):
            continue
    return out


def tree_stats(pid, table, kids):
    ticks = rss = n = 0
    stack = [pid]
    while stack:
        q = stack.pop()
        row = table.get(q)
        if not row:
            continue
        ticks += row[1]; rss += row[2]; n += 1
        stack.extend(kids.get(q, ()))
    return ticks, rss, n


def update_stats(now, table, kids):
    """Fill p["stats"] for the live sessions: cpu % (100 = one core) and rss MB of the process tree.

    A Codex app-server runs several threads in one process tree, so its numbers are split
    between them: the CPU among the threads in a turn (all of them when none is), the memory evenly.
    """
    live = [p for p in plants.values() if p["alive"]]
    if not live:
        return
    by_pid = {}
    for p in live:
        by_pid.setdefault(p.get("pid"), []).append(p)
    out = {}
    for pid, group in by_pid.items():
        st = {"cpu": None, "rss": None, "procs": 0}
        if table and pid in table:
            ticks, rss, n = tree_stats(pid, table, kids)
            prev = _pid_ticks.get(pid)
            if prev:
                dt = now - prev[1]
                if dt > 0.2:
                    st["cpu"] = round(max(0, ticks - prev[0]) / CLK_TCK / dt * 100, 1)
            _pid_ticks[pid] = (ticks, now)
            st["rss"] = round(rss * PAGE / 1048576)
            st["procs"] = n
        busy = [p for p in group if any(t.busy for t in p["tails"].values())] or group
        for p in group:
            mine = dict(st)
            if len(group) > 1:
                mine["shared"] = len(group)
                if mine["cpu"] is not None:
                    mine["cpu"] = round(mine["cpu"] / len(busy), 1) if p in busy else 0.0
                if mine["rss"] is not None:
                    mine["rss"] = round(mine["rss"] / len(group))
            p["stats"] = mine
            out[p["id"]] = mine
    for pid in list(_pid_ticks):
        if pid not in by_pid:
            del _pid_ticks[pid]
    broadcast({"type": "stats", "s": out})


_pid_ticks = {}  # pid -> (cpu ticks of its tree, when)


def collect_info(p):
    main, agents = {}, {}
    for t in p["tails"].values():
        if t.agent:
            agents[t.agent] = t.info()
        else:
            main = {"model": t.model, "effort": t.effort}
    return {"main": main, "agents": agents}


def find_transcript(cfg, sid):
    hits = glob.glob(os.path.join(cfg, "projects", "*", f"{sid}.jsonl"))
    return hits[0] if hits else None


def poll_once():
    now = time.time()
    seen = set()
    table, kids = {}, {}
    if PROC:
        table = proc_table()
        for q, row in table.items():
            kids.setdefault(row[0], []).append(q)
    for cfg in CONFIG_DIRS:
        for sf in glob.glob(os.path.join(cfg, "sessions", "*.json")):
            try:
                with open(sf) as f:
                    s = json.load(f)
                pid, sid = int(s["pid"]), s["sessionId"]
            except Exception:
                continue
            if not pid_alive(pid):
                continue
            seen.add(sid)
            p = plants.get(sid)
            if p is not None:
                p["pid"] = pid
            meta = {"name": s.get("name") or sid[:8], "status": s.get("status") or "idle"}
            # when the status last changed (ms); the views hide sessions idle for 10 s or more
            meta["statusAt"] = s.get("statusUpdatedAt") or (p and p["status"] == meta["status"] and p["statusAt"]) \
                or (int(now * 1000) if p else s.get("startedAt", 0))
            if p is None:
                p = plants[sid] = {
                    "id": sid, "src": "claude", "cfg": cfg, "cwd": s.get("cwd", ""), "started": s.get("startedAt", 0),
                    "alive": True, "deadAt": None, "tails": {}, "events": [], "transcript": None, "pid": pid, **meta,
                }
                broadcast({"type": "plant", "plant": public(p), "events": []})
            elif any(p[k] != v for k, v in meta.items()) or not p["alive"]:
                p.update(meta, alive=True, deadAt=None)
                broadcast({"type": "meta", "plant": public(p)})

    poll_codex(now, table, seen)

    for sid in list(plants):
        p = plants[sid]
        if p["alive"] and sid not in seen:
            idle_since = p["statusAt"] if p["status"] != "busy" else int(now * 1000)
            p.update(alive=False, deadAt=int(now * 1000), status="dead", statusAt=idle_since)
            broadcast({"type": "meta", "plant": public(p)})
        elif not p["alive"] and now * 1000 - p["deadAt"] > DEAD_TTL * 1000:
            del plants[sid]
            broadcast({"type": "gone", "id": sid})

    for p in plants.values():
        if not p["alive"]:
            continue
        if p["transcript"] is None and p["src"] == "claude":
            p["transcript"] = find_transcript(p["cfg"], p["id"])
            if p["transcript"]:
                p["tails"][p["transcript"]] = Tail(p["transcript"], None)
        if not p["transcript"]:
            continue
        subdir = p["transcript"][:-6] + "/subagents"
        if p["src"] == "claude" and os.path.isdir(subdir):
            for root, _, files in os.walk(subdir):
                for fn in files:
                    if fn.startswith("agent-") and fn.endswith(".jsonl"):
                        path = os.path.join(root, fn)
                        if path not in p["tails"]:
                            p["tails"][path] = Tail(path, fn[6:-6])
        new = []
        for tail in p["tails"].values():
            new.extend(tail.read_new())
        info = collect_info(p)
        changed = info != p.get("info")
        p["info"] = info
        if p["src"] == "codex":
            changed |= codex_status(p, now)
        if changed:
            broadcast({"type": "meta", "plant": public(p)})
        if not new:
            continue
        new.sort(key=lambda e: e["t"])
        p["events"].extend(new)
        del p["events"][:-MAX_EVENTS]
        for ev in new:
            broadcast({"type": "event", "id": p["id"], "ev": ev})
    update_stats(now, table, kids)


codex_metas = {}  # rollout path -> its session_meta


def poll_codex(now, table, seen):
    """Adds the live Codex threads to plants; a thread spawned by another one is its subagent."""
    live = codex_live(table) if table else {}
    for path in list(codex_metas):
        if path not in live:
            del codex_metas[path]
    if not live:
        return
    names = codex_thread_names()
    children = []
    for path, pid in sorted(live.items()):
        m = ROLLOUT_ID.search(path)
        if not m:
            continue
        tid = m.group(1)
        meta = codex_metas.get(path)
        if meta is None:
            meta = codex_metas[path] = codex_meta(path)
        parent = find_key(meta.get("source"), "parent_thread_id")
        if parent and parent != tid:
            children.append((path, tid, parent, pid, meta))
            continue
        add_codex(path, tid, pid, meta, names, now, seen)
    for path, tid, parent, pid, meta in children:
        p = plants.get(parent)
        if p is not None and p["src"] == "codex":
            if path not in p["tails"]:
                p["tails"][path] = CodexTail(path, tid)
        else:  # its parent is not running here: show it on its own
            add_codex(path, tid, pid, meta, names, now, seen)


def add_codex(path, tid, pid, meta, names, now, seen):
    seen.add(tid)
    p = plants.get(tid)
    if p is None:
        p = plants[tid] = {
            "id": tid, "src": "codex", "cfg": None, "cwd": meta.get("cwd", ""),
            "started": ts_ms(meta["timestamp"]) if meta.get("timestamp") else int(now * 1000),
            "alive": True, "deadAt": None, "tails": {path: CodexTail(path, None)}, "events": [], "transcript": path,
            "pid": pid, "name": names.get(tid) or tid[:8], "status": "idle", "statusAt": int(now * 1000),
        }
        broadcast({"type": "plant", "plant": public(p), "events": []})
        return
    p["pid"] = pid
    if not p["alive"]:
        p.update(alive=True, deadAt=None)
        broadcast({"type": "meta", "plant": public(p)})


def codex_status(p, now):
    """Name and status of a Codex thread from its rollout (it has no session file); True if they changed."""
    t = p["tails"].get(p["transcript"])
    if t is None:
        return False
    name = codex_thread_names().get(p["id"]) or t.prompt or p["id"][:8]
    status = "busy" if t.busy else "idle"
    at = t.status_at or p["statusAt"]
    if (name, status, at) == (p["name"], p["status"], p["statusAt"]):
        return False
    p.update(name=name, status=status, statusAt=at)
    return True


def poller():
    while True:
        try:
            with lock:
                poll_once()
        except Exception as e:  # a strange file must not kill the thread
            print("poll error:", e, flush=True)
        time.sleep(POLL_S)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/events":
            return self.sse()
        page = {"/": "mycelium.html", "/mycelium": "mycelium.html", "/garden": "garden.html"}.get(path)
        if page:
            with open(os.path.join(HERE, page), "rb") as f:
                body = f.read()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_error(404)

    def sse(self):
        q = queue.Queue()
        with lock:
            snap = {"type": "snapshot", "now": int(time.time() * 1000),
                    "plants": [{"plant": public(p), "events": p["events"]} for p in plants.values()]}
            clients.append(q)
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(f"data: {json.dumps(snap, ensure_ascii=False)}\n\n".encode())
            self.wfile.flush()
            while True:
                try:
                    data = q.get(timeout=15)
                    self.wfile.write(f"data: {data}\n\n".encode())
                except queue.Empty:
                    self.wfile.write(b": ping\n\n")
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            with lock:
                clients.remove(q)


if __name__ == "__main__":
    threading.Thread(target=poller, daemon=True).start()
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    srv.daemon_threads = True
    print(f"agents view at http://127.0.0.1:{PORT}", flush=True)
    srv.serve_forever()

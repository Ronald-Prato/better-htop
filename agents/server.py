#!/usr/bin/env python3
"""Streams what the live Claude Code sessions on this machine are doing, over SSE.

Reads <config>/sessions/<pid>.json (who is alive) and tails the .jsonl transcripts
(what each one is doing), subagents included. Config dirs are ~/.claude, any
~/.claude-* and $CLAUDE_CONFIG_DIR. Standard library only; reads only the new
bytes of each file.
"""
import glob
import json
import os
import queue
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
                out.append({"t": tms, "k": "tool", "tool": name, "d": describe(name, c.get("input")), "a": agent})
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
                tms = ts_ms(ts)
                if self.first is None:
                    self.first = tms
                self.last = tms
            try:
                evs.extend(parse(d, self.agent))
            except Exception:
                continue
        return evs


def broadcast(msg):
    data = json.dumps(msg, ensure_ascii=False)
    for q in clients:
        q.put(data)


def public(p):
    return {k: p.get(k) for k in ("id", "name", "cwd", "status", "statusAt", "alive", "started", "deadAt", "info")}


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
            meta = {"name": s.get("name") or sid[:8], "status": s.get("status") or "idle"}
            # when the status last changed (ms); the views hide sessions idle for 10 s or more
            meta["statusAt"] = s.get("statusUpdatedAt") or (p and p["status"] == meta["status"] and p["statusAt"]) \
                or (int(now * 1000) if p else s.get("startedAt", 0))
            if p is None:
                p = plants[sid] = {
                    "id": sid, "cfg": cfg, "cwd": s.get("cwd", ""), "started": s.get("startedAt", 0),
                    "alive": True, "deadAt": None, "tails": {}, "events": [], "transcript": None, **meta,
                }
                broadcast({"type": "plant", "plant": public(p), "events": []})
            elif any(p[k] != v for k, v in meta.items()) or not p["alive"]:
                p.update(meta, alive=True, deadAt=None)
                broadcast({"type": "meta", "plant": public(p)})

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
        if p["transcript"] is None:
            p["transcript"] = find_transcript(p["cfg"], p["id"])
            if p["transcript"]:
                p["tails"][p["transcript"]] = Tail(p["transcript"], None)
        if not p["transcript"]:
            continue
        subdir = p["transcript"][:-6] + "/subagents"
        if os.path.isdir(subdir):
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
        if info != p.get("info"):
            p["info"] = info
            broadcast({"type": "meta", "plant": public(p)})
        if not new:
            continue
        new.sort(key=lambda e: e["t"])
        p["events"].extend(new)
        del p["events"][:-MAX_EVENTS]
        for ev in new:
            broadcast({"type": "event", "id": p["id"], "ev": ev})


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

#!/usr/bin/env python3
"""Records what the real Claude Code or Codex draws in a terminal.

    python3 crates/gwt/tests/looks/record.py claude claude crates/gwt/tests/looks
    python3 crates/gwt/tests/looks/record.py codex <path of codex> crates/gwt/tests/looks

Nobody signs in and nothing leaves this machine: the tool runs in an empty home,
and a server in this script stands in for the model. So a recording holds no
account, no name and no word of a person. It is `<tool>-<version>.ansi`, every
byte the tool wrote, and `<tool>-<version>.json`, which tells where in it each
state is complete. What it types is made up here, never what a person wrote. `real_tool_looks_test.rs` types into them as gwt does.
Linux only: the folder that the tool shows is always the same.
"""

import fcntl
import http.server
import json
import os
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import termios
import threading
import time
import uuid
from pathlib import Path

ROWS, COLS = 40, 120
PLACE = Path("/var/tmp/gwt-tool-looks")
SAYS = "All is well."
# Without these words on it a screen is not what its name says.
MARKS = {
    "claude": {"idle": "bypass permissions on", "busy": "esc to interrupt", "queued while busy": "queued messages", "limit": "Usage limit reached"},
    "codex": {"idle": "Ask Codex to do anything", "busy": "esc to interrupt", "limit": "hit your usage limit"},
}
QUESTIONS = {
    ("claude", "asks about the folder"): "Yes, I trust this folder",
    ("claude", "asks before a command"): "Do you want to",
    ("claude", "lets the person choose"): "Which storage?",
    ("codex", "asks about the folder"): "Trust this folder?",
    ("codex", "asks before a command"): "Would you like to run",
}
# What people and gwt type. Each is pasted, as gwt does it.
TEXTS = {
    "short": "Go on",
    "japanese": "緑の箱を、棚に三つ並べて下さい",
    "lines": "Please do it:\n- the first\n- the second",
    "wrapped": "This one is longer than the terminal is wide, so that the tool has to break it, and the rest of it stands in the line below the first one.",
    "long": "\n".join(f"Line {n} of a long text that nobody would type by hand." for n in range(1, 31)),
}


class Model(http.server.BaseHTTPRequestHandler):
    """Answers like the API of either tool, as `now` says."""

    now: dict = {}
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.answer(404, {})

    def answer(self, code, body, headers=()):
        said = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(said)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(said)

    def stream(self, events):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        for kind, body in events:
            self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **body})}\n\n".encode())
            self.wfile.flush()
        self.close_connection = True

    def do_POST(self):
        try:
            self.reply()
        except (BrokenPipeError, ConnectionResetError):
            pass  # The run is over, and with it the tool.

    def reply(self):
        asked = json.loads(self.rfile.read(int(self.headers["content-length"])) or "{}")
        ends = int(time.time()) + 7200
        if "/responses" in self.path:
            if self.now.get("limit"):
                return self.answer(429, {"error": {"type": "usage_limit_reached", "message": "The usage limit has been reached", "plan_type": "pro", "resets_at": ends}})
            return self.stream(self.codex())
        if "count_tokens" in self.path:
            return self.answer(200, {"input_tokens": 10})
        if not self.path.startswith("/v1/messages"):
            return self.answer(404, {})
        if self.now.get("limit"):
            limit = "anthropic-ratelimit-unified"
            headers = [(f"{limit}-status", "rejected"), (f"{limit}-representative-claim", "five_hour"), (f"{limit}-reset", str(ends)), (f"{limit}-5h-status", "rejected"), (f"{limit}-5h-reset", str(ends))]
            return self.answer(429, {"type": "error", "error": {"type": "rate_limit_error", "message": "This request would exceed your account's rate limit."}}, headers)
        message = {"id": "msg_1", "type": "message", "role": "assistant", "model": asked.get("model"), "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 1}}
        if not asked.get("stream"):
            return self.answer(200, {**message, "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn"})
        # Beside the turn itself it asks for a title and the like, with no tools.
        return self.stream(self.claude(message, bool(asked.get("tools"))))

    def claude(self, message, is_turn):
        yield "message_start", {"message": message}
        if is_turn:
            time.sleep(self.now.get("wait", 0))
        tool = self.now.pop("tool", None) if is_turn else None
        if tool:
            name, given = tool
            yield "content_block_start", {"index": 0, "content_block": {"type": "tool_use", "id": f"toolu_{uuid.uuid4().hex[:12]}", "name": name, "input": {}}}
            yield "content_block_delta", {"index": 0, "delta": {"type": "input_json_delta", "partial_json": json.dumps(given)}}
        else:
            yield "content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}
            yield "content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": SAYS}}
        yield "content_block_stop", {"index": 0}
        yield "message_delta", {"delta": {"stop_reason": "tool_use" if tool else "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 5}}
        yield "message_stop", {}

    def codex(self):
        yield "response.created", {"response": {"id": "resp_1"}}
        time.sleep(self.now.get("wait", 0))
        tool = self.now.pop("tool", None)
        if tool:
            name, given = tool
            call = f"call_{uuid.uuid4().hex[:12]}"
            body = {"type": "custom_tool_call", "input": given} if isinstance(given, str) else {"type": "function_call", "arguments": json.dumps(given)}
            yield "response.output_item.done", {"output_index": 0, "item": {"id": f"fc_{call}", "call_id": call, "name": name, **body}}
        else:
            item = {"type": "message", "id": "msg_1", "role": "assistant"}
            text = {"type": "output_text", "text": SAYS, "annotations": []}
            yield "response.output_item.added", {"output_index": 0, "item": {**item, "content": []}}
            yield "response.output_text.delta", {"output_index": 0, "content_index": 0, "item_id": "msg_1", "delta": SAYS}
            yield "response.output_item.done", {"output_index": 0, "item": {**item, "content": [text]}}
        usage = {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15, "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}}
        yield "response.completed", {"response": {"id": "resp_1", "usage": usage}}


class Tool:
    """One run of the tool, in a terminal of its own."""

    def __init__(self, tool, binary, port, args, trusted=True, colors=True):
        if PLACE.exists():
            shutil.rmtree(PLACE)
        home, project = PLACE / "home", PLACE / "project"
        project.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", project], check=True)
        env = {"HOME": str(home), "PATH": os.environ["PATH"], "TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": "en_US.UTF-8", "TZ": "UTC",
               # Whatever is not the server of this script gets no answer.
               "HTTPS_PROXY": "http://127.0.0.1:9", "HTTP_PROXY": "http://127.0.0.1:9", "NO_PROXY": "127.0.0.1"}
        if tool == "claude":
            (home / ".claude").mkdir(parents=True)
            zero = "00000000-0000-4000-8000-00000000000"
            answered = {"hasCompletedOnboarding": True, "theme": "dark", "oauthAccount": {"accountUuid": f"{zero}0", "emailAddress": "person@example.invalid", "organizationUuid": f"{zero}1"}}
            if trusted:
                answered["projects"] = {str(project): {"hasTrustDialogAccepted": True}}
            (home / ".claude.json").write_text(json.dumps(answered))
            sign_in = {"accessToken": "fixture-only", "refreshToken": "fixture-only", "expiresAt": 4102444800000, "subscriptionType": "max", "scopes": ["user:inference", "user:profile"]}
            (home / ".claude/.credentials.json").write_text(json.dumps({"claudeAiOauth": sign_in}))
            env |= {"ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1", "IS_SANDBOX": "1"}
        else:
            (home / ".codex").mkdir(parents=True)
            settings = ['model = "gpt-6.3-astra"', 'model_provider = "stand_in"', "check_for_update_on_startup = false", "[analytics]", "enabled = false",
                        "[model_providers.stand_in]", 'name = "Stand-in"', f'base_url = "http://127.0.0.1:{port}/v1"', 'wire_api = "responses"', "requires_openai_auth = false"]
            if trusted:
                settings += [f'[projects."{project}"]', 'trust_level = "trusted"']
            (home / ".codex/config.toml").write_text("\n".join(settings) + "\n")
            env |= {"CODEX_HOME": str(home / ".codex")}
            args = ["--no-daemon", "--no-alt-screen", *args]
        # What a terminal answers by itself, as gwt's does.
        self.answers = [(b"\x1b[6n", b"\x1b[1;1R"), (b"\x1b[c", b"\x1b[?62;22c")]
        if colors:
            self.answers += [(b"\x1b]10;?", b"\x1b]10;rgb:e8e8/eaea/eded\x1b\\"), (b"\x1b]11;?", b"\x1b]11;rgb:0a0a/0d0d/1212\x1b\\")]
        self.said = b""
        self.pid, self.terminal = pty.fork()
        if self.pid == 0:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
            os.chdir(project)
            os.execvpe(binary, [tool, *args], env)

    def read(self, quiet=0.8, most=8.0, least=0.0):
        """Until it has drawn nothing for `quiet` seconds."""
        begun = last = time.monotonic()
        while time.monotonic() - begun < most:
            ready, _, _ = select.select([self.terminal], [], [], 0.05)
            if ready:
                try:
                    said = os.read(self.terminal, 65536)
                except OSError:
                    return
                self.said += said
                last = time.monotonic()
                for ask, answer in self.answers:
                    if ask in said:
                        os.write(self.terminal, answer)
            elif time.monotonic() - last > quiet and time.monotonic() - begun > least:
                return

    def key(self, keys, **until):
        os.write(self.terminal, keys.encode())
        self.read(**until)

    def paste(self, text, **until):
        self.key(f"\x1b[200~{text}\x1b[201~", **until)

    def drew(self, words, since):
        """Whether it wrote these words, with whatever it put between them."""
        plain = re.sub(rb"\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\\\)|.)", b"", self.said[since:])
        return re.sub(r"\s", "", words) in re.sub(r"\s", "", plain.decode(errors="replace"))

    def end(self):
        # The program may be a script that started the real one. The terminal
        # made them a group of their own.
        try:
            os.killpg(self.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(self.pid, 0)
        for _ in range(100):
            try:
                os.killpg(self.pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        os.close(self.terminal)


def main():
    tool, binary, out = sys.argv[1], sys.argv[2], Path(sys.argv[3])
    if PLACE.exists() and not (PLACE / "project").exists():
        sys.exit(f"{PLACE} is not from this script")
    # It is started in another folder.
    binary = os.path.abspath(shutil.which(binary) or binary)
    version = re.search(r"\d+\.\d+\.\d+", subprocess.run([binary, "--version"], capture_output=True, text=True, check=True).stdout)[0]
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_address[1]
    is_claude = tool == "claude"
    unasked = ["--dangerously-skip-permissions", "--settings", '{"skipDangerousModePermissionPrompt":true}'] if is_claude else ["--dangerously-bypass-approvals-and-sandbox"]
    runs, said, clock = [], b"", None

    def run(name, args, body, **more):
        nonlocal said, clock
        Model.now = {}
        own, states = Tool(tool, binary, port, args, **more), {}

        def done(state):
            nonlocal clock
            since = max(states.values(), default=0)
            if state.endswith("answered"):
                mark = SAYS
            else:
                mark = QUESTIONS[tool, name] if state == "question" else MARKS[tool].get(state)
            if mark and not own.drew(mark, since):
                screen = out / f"{tool}-{version}.stopped"
                screen.write_bytes(own.said)
                sys.exit(f"{tool} {version}, {name} / {state}: it does not show {mark!r}. Look at it in {screen}, and change this script.")
            states[state] = len(own.said)
            if state == "limit":
                clock = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())

        try:
            own.read(least=3, most=4)  # Codex plays a while with stars.
            body(own, done)
        finally:
            own.end()
        runs.append({"name": name, "from": len(said), "states": states})
        said += own.said

    # As gwt starts it: nobody is asked before a command.
    def works(own, done):
        done("idle")
        for name, text in TEXTS.items():
            own.paste(text)
            done(name)
            own.key("\r", least=1)
            done(f"{name} answered")
        Model.now = {"wait": 9}
        own.paste(TEXTS["short"])
        own.key("\r", quiet=9, most=2)
        done("busy")
        for name in ["short", "japanese"]:
            own.paste(TEXTS[name], quiet=9, most=1)
            done(f"{name} while busy")
            if name == "short":
                own.key("\x15", quiet=9, most=1)
                done("cleared while busy")
        own.key("\r", quiet=9, most=1)
        done("queued while busy")
        Model.now = {}
        own.read(least=9, most=15)
        done("queued answered")
        Model.now = {"limit": True}
        own.paste(TEXTS["short"])
        own.key("\r", least=2)
        done("limit")

    def asks(own, done):
        done("question")

    def chooses(own, done):
        question = {"question": "Which storage?", "header": "Storage", "multiSelect": False, "options": [{"label": "JSON", "description": "Keep it as it is"}, {"label": "SQLite", "description": "Faster with many records"}]}
        Model.now = {"tool": ("AskUserQuestion", {"questions": [question]})}
        own.paste(TEXTS["short"])
        own.key("\r", least=2)
        done("question")

    def permits(own, done):
        Model.now = {"tool": ("Bash", {"command": "touch new-file", "description": "Make a file"}) if is_claude else ("exec", 'const done = await tools.exec_command({ cmd: "touch new-file", sandbox_permissions: "require_escalated", justification: "May I make a file?" }); text(done);')}
        own.paste(TEXTS["short"])
        own.key("\r", least=2)
        done("question")

    run("works", unasked, works)
    if not is_claude:
        # Codex shades its input line only in a terminal that told its colors in
        # time. Otherwise it draws a rule above it and one below.
        run("works, knowing no colors", unasked, works, colors=False)
    run("asks about the folder", unasked, asks, trusted=False)
    run("asks before a command", ["--permission-mode", "default"] if is_claude else ["-a", "on-request", "-s", "read-only"], permits)
    if is_claude:
        run("lets the person choose", unasked, chooses)
    server.shutdown()
    name = f"{'claude-code' if is_claude else 'codex'}-{version}"
    (out / f"{name}.ansi").write_bytes(said)
    (out / f"{name}.json").write_text(json.dumps({"tool": tool, "version": version, "rows": ROWS, "cols": COLS, "clock": clock, "texts": TEXTS, "runs": runs}, ensure_ascii=False, indent=1) + "\n")
    print(name, len(said), "bytes")


if __name__ == "__main__":
    main()

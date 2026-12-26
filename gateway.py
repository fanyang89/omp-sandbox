"""A per-launch Unix socket to the host OMP gateway. No inbound TCP listener."""

from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler
import json
from pathlib import Path
import secrets
import shutil
import socketserver
import subprocess
import threading


MODELS = {
    "astra": "openai-codex/gpt-6.3-astra",
    "flash": "opencode-go/deepseek-v4.1-flash",
}
ENDPOINT = "/v1/chat/completions"
GUEST = "/opt/omp-bridge"


def request_body(data):
    if not isinstance(data, dict) or data.get("model") not in tuple(MODELS):
        raise ValueError("unknown model")
    messages = data.get("messages")
    if not isinstance(messages, list) or not messages:
        raise ValueError("missing messages")
    for message in messages:
        if not isinstance(message, dict):
            raise ValueError("invalid message")
        content = message.get("content")
        if isinstance(content, list):
            if not all(
                isinstance(item, dict)
                and item.get("type") == "text"
                and isinstance(item.get("text"), str)
                for item in content
            ):
                raise ValueError("only text content supported")
        elif content is not None and not isinstance(content, str):
            raise ValueError("invalid content")
    tools = data.get("tools") or []
    if not isinstance(tools, list) or not all(
        isinstance(tool, dict) and tool.get("type") == "function" for tool in tools
    ):
        raise ValueError("only function tools supported")
    body = {
        key: data[key]
        for key in (
            "messages",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "stream",
            "stream_options",
            "temperature",
            "max_tokens",
            "max_completion_tokens",
            "reasoning_effort",
            "top_p",
            "stop",
            "response_format",
        )
        if key in data
    }
    body["model"] = MODELS[data["model"]]
    if data["model"] == "astra":
        body.setdefault("reasoning_effort", "medium")
    return body


def infer(omp, body):
    packet = {"id": 1, "path": ENDPOINT, "body": body}
    result = subprocess.run(
        [omp, "auth-gateway", "stdio", "--no-extensions"],
        cwd="/",
        input=json.dumps(packet).encode() + b"\n",
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=300,
        check=True,
    )
    response = json.loads(result.stdout.splitlines()[-1])
    if response["id"] != 1 or response["status"] != 200:
        raise ValueError("gateway request failed")
    return response["body"]


class Handler(BaseHTTPRequestHandler):
    timeout = 30

    def log_message(self, *args):
        pass

    def do_POST(self):
        if self.path != ENDPOINT:
            self.send_error(404)
            return
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= 8 * 1024 * 1024:
                self.send_error(413)
                return
            body = request_body(json.loads(self.rfile.read(size)))
        except (ValueError, RecursionError):
            self.send_error(400)
            return
        if not self.server.capacity.acquire(blocking=False):
            self.send_error(429)
            return
        try:
            answer = infer(self.server.omp, body)
        except (
            OSError,
            subprocess.SubprocessError,
            IndexError,
            KeyError,
            TypeError,
            ValueError,
        ):
            self.send_error(502, "Host model request failed")
            return
        finally:
            self.server.capacity.release()
        stream = isinstance(answer, str)
        raw = answer.encode() if stream else json.dumps(answer).encode()
        self.send_response(200)
        self.send_header(
            "Content-Type", "text/event-stream" if stream else "application/json"
        )
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


@contextmanager
def bridge(state, root, name, omp):
    key = hashlib.sha256(f"{root}\0{name}".encode()).hexdigest()[:20]
    folder = state / "bridges" / key
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    shutil.copyfile(Path(__file__).with_name("guest.py"), folder / "guest.py")
    path = folder / secrets.token_hex(6)
    with socketserver.ThreadingUnixStreamServer(str(path), Handler) as server:
        server.omp = omp
        server.capacity = threading.BoundedSemaphore(6)
        server.daemon_threads = True
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield (
                folder,
                ["python3", "-I", GUEST + "/guest.py", GUEST + "/" + path.name],
            )
        finally:
            server.shutdown()
            path.unlink(missing_ok=True)

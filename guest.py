"""Run inside the container. Relay the local OMP HTTP client to a Unix socket."""

import json
import os
from pathlib import Path
import select
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.socket(socket.AF_UNIX) as upstream:
            upstream.connect(sys.argv[1])
            peers = {self.request: upstream, upstream: self.request}
            while True:
                ready, _, _ = select.select(list(peers), [], [], 330)
                if not ready:
                    return
                for source in ready:
                    chunk = source.recv(65536)
                    if not chunk:
                        return
                    peers[source].sendall(chunk)


def main():
    with (
        socketserver.ThreadingTCPServer(("127.0.0.1", 0), Relay) as server,
        tempfile.TemporaryDirectory() as directory,
    ):
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        provider = {
            "baseUrl": f"http://127.0.0.1:{server.server_address[1]}/v1",
            "api": "openai-completions",
            "apiKey": "local-placeholder",
            "models": [
                {
                    "id": key,
                    "name": key,
                    "reasoning": key == "astra",
                    "contextWindow": window,
                    "maxTokens": 16384,
                }
                for key, window in (("astra", 500000), ("flash", 128000))
            ],
        }
        agent = Path(directory)
        (agent / "models.yml").write_text(
            json.dumps({"providers": {"bridge": provider}})
        )
        (agent / "config.yml").write_text(
            json.dumps(
                {
                    "modelRoles": {"default": "bridge/astra:medium"},
                    "task": {
                        "agentModelOverrides": {
                            k: "bridge/flash" for k in ("scout", "task", "sonic")
                        }
                    },
                }
            )
        )
        env = dict(
            os.environ,
            PI_CODING_AGENT_DIR=directory,
            NO_PROXY="127.0.0.1,localhost",
            no_proxy="127.0.0.1,localhost",
        )
        return subprocess.call(sys.argv[2:], env=env)


if __name__ == "__main__":
    sys.exit(main())

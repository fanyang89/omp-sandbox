import http.client
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import gateway


class GatewayTest(unittest.TestCase):
    def test_restricted_routes(self):
        with tempfile.TemporaryDirectory(
            dir="/tmp/opencode" if Path("/tmp/opencode").is_dir() else None
        ) as tmp:
            with gateway.bridge(Path(tmp), Path("/repo"), "demo", "/bin/omp") as (
                folder,
                cmd,
            ):
                path = folder / Path(cmd[-1]).name

                def post(body, route=gateway.ENDPOINT):
                    with socket.socket(socket.AF_UNIX) as sock:
                        sock.connect(str(path))
                        data = json.dumps(body).encode()
                        sock.sendall(
                            f"POST {route} HTTP/1.0\r\nContent-Length: {len(data)}\r\n\r\n".encode()
                            + data
                        )
                        response = http.client.HTTPResponse(sock)
                        response.begin()
                        return response.status, response.read()

                data = {
                    "model": "flash",
                    "messages": [{"role": "user", "content": "hello"}],
                }
                with patch("gateway.infer", return_value="data: [DONE]\n\n") as infer:
                    self.assertEqual(post(data, "/v1/models")[0], 404)
                    self.assertEqual(post(dict(data, model="@default"))[0], 400)
                    self.assertEqual(
                        post(dict(data, tools=[{"type": "web_search"}]))[0], 400
                    )
                    self.assertEqual(
                        post(
                            dict(data, messages=[{"content": [{"type": "image_url"}]}])
                        )[0],
                        400,
                    )
                    infer.assert_not_called()
                    self.assertEqual(
                        post(dict(data, baseUrl="ignored")), (200, b"data: [DONE]\n\n")
                    )
                    infer.assert_called_once_with(
                        "/bin/omp", dict(data, model=gateway.MODELS["flash"])
                    )
                    infer.side_effect = ValueError("private diagnostic")
                    status, content = post(data)
                    self.assertEqual(status, 502)
                    self.assertNotIn(b"private diagnostic", content)
            self.assertFalse(path.exists())

    def test_stdio(self):
        output = b'{"ready":true}\n{"id":1,"status":200,"body":{"choices":[]}}\n'
        with patch(
            "subprocess.run", return_value=subprocess.CompletedProcess([], 0, output)
        ) as run:
            self.assertEqual(
                gateway.infer("/bin/omp", {"model": "flash"}), {"choices": []}
            )
            self.assertEqual(
                run.call_args.args[0],
                ["/bin/omp", "auth-gateway", "stdio", "--no-extensions"],
            )
            self.assertEqual(run.call_args.kwargs["cwd"], "/")
            self.assertEqual(
                json.loads(run.call_args.kwargs["input"])["path"], gateway.ENDPOINT
            )

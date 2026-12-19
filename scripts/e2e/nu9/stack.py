"""Own the disposable live `zakurad` PR #3029 node, zero-PIR stream server,
opt-in Discovery PIR server, and private Unix control socket."""

import json
import os
import socketserver
import subprocess
import tempfile
import threading
from contextlib import ExitStack, contextmanager
from pathlib import Path


class Control(socketserver.StreamRequestHandler):
    def handle(self):
        raw = self.rfile.readline(4096).decode("utf-8").strip()
        req = json.loads(raw) if raw else {"action": "attach"}
        reply = self.server.stack.call(req)
        self.wfile.write(json.dumps(reply).encode() + b"\n")


def stop(process):
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=10)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


class Stack:
    def __init__(self, resources, folder, zakurad_bin, worker):
        self.resources = resources
        # Strip any ZAKURA_* env vars so zakurad's figment config loader never
        # sees caller variables like ZAKURA_DIR.
        env = {k: v for k, v in os.environ.items() if not k.startswith("ZAKURA")}
        self.process = subprocess.Popen(
            [str(worker), "host"],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        resources.callback(stop, self.process)
        self.process.stdin.write(
            json.dumps({"action": "start", "zakurad_bin": str(zakurad_bin)}) + "\n"
        )
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError("vizor-nu9 host exited during start")
        info = json.loads(line)
        self.rpc_url = info["rpcUrl"]
        self.stream_url = info["streamUrl"]
        self.genesis = info["genesis"]
        self.socket = folder / "topology.sock"
        server = socketserver.UnixStreamServer(str(self.socket), Control)
        server.stack = self
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        resources.callback(server.server_close)
        resources.callback(thread.join)
        resources.callback(server.shutdown)

    def call(self, req):
        action = req.get("action", "attach")
        result = {}
        if action in ("stats", "publish_discovery"):
            self.process.stdin.write(json.dumps(req) + "\n")
            self.process.stdin.flush()
            line = self.process.stdout.readline()
            if not line:
                raise RuntimeError(f"vizor-nu9 host exited during {action}")
            result = json.loads(line)
        elif action != "attach":
            raise ValueError(f"unsupported host action: {action}")
        return {
            "rpcUrl": self.rpc_url,
            "streamUrl": self.stream_url,
            "genesis": self.genesis,
            "result": result,
        }


@contextmanager
def live(zakurad_bin, worker):
    with tempfile.TemporaryDirectory(prefix="vizor-nu9-") as work, ExitStack() as resources:
        yield Stack(resources, Path(work), zakurad_bin, worker)

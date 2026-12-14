"""Windows developer-build smoke test. Input goes only to the isolated test PID."""
import json
import os
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

root = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(root / "tools/m1.4"))
from desktop_input import capture, click, window
from desktop_job import check, measure, user

out = root / "target/uc"
prompt = "Hello from the desktop"
answer = "Desktop reply received."
received = threading.Event()


class Endpoint(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/test/v1/messages" or self.headers.get("x-api-key") != "local-only-test-key":
            self.send_error(403)
            return
        if prompt in json.dumps(body["messages"]) and (preset == "chat" or body.get("tools")):
            received.set()
        frames = [
            ("message_start", dict(message=dict(usage=dict(input_tokens=12, output_tokens=0)))),
            ("content_block_start", dict(index=0, content_block=dict(type="text", text=""))),
            ("content_block_delta", dict(index=0, delta=dict(type="text_delta", text=answer))),
            ("content_block_stop", dict(index=0)),
            ("message_delta", dict(delta=dict(stop_reason="end_turn"), usage=dict(output_tokens=5))),
            ("message_stop", {}),
        ]
        data = "".join(f"event: {kind}\ndata: {json.dumps(dict(type=kind, **value))}\n\n"
                       for kind, value in frames).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def interact(pid, started):
    time.sleep(6)
    h = window(pid)
    if not h:
        raise RuntimeError("missing GPUI window")
    def snap(name):
        image = capture(h)
        image.thumbnail((900, 750))
        image.save(out / f"chat-{preset}-{name}.png")
    snap("start")
    w, height = capture(h).size
    if (w, height) != (1949, 1394):
        raise RuntimeError("unexpected test window size")
    click(h, round(w * .43), round(height * .535))
    time.sleep(.4)
    for char in prompt:
        check(user.PostMessageW(h, 0x102, ord(char), 1))
    time.sleep(.8)
    snap("input")
    click(h, round(w * .925), round(height * .63))
    received.wait(12)
    time.sleep(3)
    snap("reply")
    check(user.PostMessageW(h, 0x10, 0, 0))
    return dict(size=[w, height], received=received.is_set())


def reopen(pid, started):
    time.sleep(5)
    h = window(pid)
    image = capture(h)
    image.thumbnail((900, 750))
    image.save(out / f"chat-{preset}-reopened.png")
    check(user.PostMessageW(h, 0x10, 0, 0))
    return "reopened"


def run(preset):
    received.clear()
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        home = Path(directory) / "home"
        workspace = Path(directory) / "workspace"
        workspace.mkdir()
        desktop = home / "official-desktop"
        profile = desktop / "profiles/desktop"
        profile.mkdir(parents=True)
        patch = [dict(id="llm-deepseek", config=dict(
            apiKeyEnv="DSHR_DESKTOP_MANAGED_KEY", baseURL=f"http://127.0.0.1:{server.server_port}/test"))]
        if preset == "chat":
            patch.append(dict(id="agent-preset-registry", config=dict(default="chat")))
        (profile / "cordis.patch.yml").write_text(json.dumps(patch))
        (desktop / ".credentials.yaml").write_text(json.dumps(dict(
            version=1, refs=dict(DSHR_DESKTOP_MANAGED_KEY="local-only-test-key"))))
        env = dict(os.environ, DSHR_DESKTOP_HOME=str(home))
        for key in ("DSHR_DESKTOP_DSH", "DSHR_DESKTOP_SCRIPT", "DSHR_FORCE_MOCK", "DEEPSEEK_API_KEY",
                    "DEEPSEEK_BASE_URL", "DSHR_DESKTOP_MANAGED_KEY", "ELECTRON_RUN_AS_NODE"):
            env.pop(key, None)
        result = measure([root / "target/debug/dshr.exe"], env, workspace, interact, classify=True)
        print(preset, json.dumps(result), flush=True)
        if not received.is_set():
            raise RuntimeError("test endpoint did not receive the submitted prompt")
        restart = measure([root / "target/debug/dshr.exe"], env, workspace, reopen, classify=True)
        server.shutdown()
        print(preset, json.dumps(restart), flush=True)
        for report in (result, restart):
            if report["activeAtDrain"] or report["missingStarts"] or report["missingExits"]:
                raise RuntimeError("incomplete process trace")
            for event in report["events"]:
                if event[1] == "start" and event[3] != "dshr.exe" and event[-1] != "node-executor":
                    raise RuntimeError("unexpected child process")


if __name__ == "__main__":
    for preset in ("standard", "chat"):
        run(preset)

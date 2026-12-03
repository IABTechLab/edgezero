import http.server
import threading
import importlib.util
import json
import os
import socket
import time
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("geo_load", Path(__file__).with_name("load.py"))
loader = importlib.util.module_from_spec(spec)
spec.loader.exec_module(loader)

FAKE_SPIN = '''#!/usr/bin/env python3
import http.server, json, os, signal, sys, time
from pathlib import Path
Path(os.environ["GEO_TEST_PID"]).write_text(str(os.getpid()))
mode = os.environ["GEO_TEST_MODE"]
if mode == "shim" and Path(sys.argv[0]).name != "spin": sys.exit(20)
if os.getcwd() != os.environ["GEO_TEST_CWD"]: sys.exit(21)
if sys.argv[sys.argv.index("--listen") + 1] != "127.0.0.1:0": sys.exit(22)
stage = Path(sys.argv[sys.argv.index("--temp") + 1]); stage.mkdir()
(stage / "staged-artifact").write_text("owned")
Path(os.environ["GEO_TEST_ROOT"]).write_text(str(stage.parent))
if mode == "readiness": time.sleep(60)
child = os.fork()
if child:
    Path(os.environ["GEO_TEST_CHILD"]).write_text(str(child))
    if mode == "early_exit": time.sleep(0.1); sys.exit(0)
    while True: time.sleep(60)
signal.signal(signal.SIGTERM, signal.SIG_IGN)
class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if mode == "publication": time.sleep(60)
        if mode == "early_exit": time.sleep(0.3)
        if self.path != "/publish":
            Path(os.environ["GEO_TEST_LEAK"]).write_text("redirect credential received")
        if mode == "redirect" and self.path == "/publish":
            self.send_response(302); self.send_header("Location", "/sink"); self.end_headers(); return
        if mode == "drip":
            self.send_response(200); self.send_header("Content-Length", "24"); self.end_headers()
            for _ in range(24):
                self.wfile.write(b" "); self.wfile.flush(); time.sleep(0.1)
            return
        expected = os.environ["SPIN_VARIABLE_LOADER_TOKEN"]
        if self.headers.get("x-edgezero-loader-token") != expected:
            self.send_response(401); self.end_headers(); return
        report = {"objects":1,"written":1,"identical":0,"pin":"a"*64+"@"+"b"*64}
        if mode == "bad_pin": report["pin"] = "wrong"
        if mode == "bad_count": report["written"] = 0
        if mode == "bool_count": report["objects"] = True
        payload = json.dumps(report).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(payload)))
        self.end_headers(); self.wfile.write(payload)
    def do_GET(self):
        Path(os.environ["GEO_TEST_LEAK"]).write_text(self.headers.get("x-edgezero-loader-token", "missing"))
        self.send_response(200); self.end_headers()
    def log_message(self, *_): pass
server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
Path(os.environ["GEO_TEST_PORT"]).write_text(str(server.server_port))
print(json.dumps({"base_url":"http://127.0.0.1:"+str(server.server_port),"routes":[{"component":"loader"}]}, indent=2), flush=True)
server.serve_forever()
'''

class RunnerTests(unittest.TestCase):
    def run_case(self, mode):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            fake = root / "spin"
            fake.write_text(FAKE_SPIN)
            fake.chmod(0o700)
            if mode == "shim":
                dispatcher = root / "dispatcher"
                fake.rename(dispatcher)
                fake.symlink_to(dispatcher)
            wasm = root / "loader.wasm"
            wasm.write_bytes(b"test")
            artifact = root / "artifact"
            artifact.mkdir()
            (artifact / "receipt.json").write_text(json.dumps({"manifest_key":"geo/v1/"+"a"*64+"/manifest", "manifest_hash":[187]*32}))
            (artifact / "inventory.json").write_text(json.dumps([{"key":"manifest"}]))
            config = root / "runtime.toml"
            config.write_text(f'[key_value_store.geo]\ntype="spin"\npath="{root}/db"\n')
            pid = root / "pid"
            variables = dict(GEO_TEST_MODE=mode, GEO_TEST_PID=str(pid), GEO_TEST_CWD=os.getcwd(),
                             GEO_TEST_ROOT=str(root / "staging"), GEO_TEST_CHILD=str(root / "child"),
                             GEO_TEST_PORT=str(root / "port"), GEO_TEST_LEAK=str(root / "leak"))
            old = {key: os.environ.get(key) for key in variables}
            os.environ.update(variables)
            spawned = []
            original_popen = loader.subprocess.Popen
            def start(*args, **kwargs):
                child = original_popen(*args, **kwargs)
                spawned.append(child)
                return child
            try:
                with patch.object(loader.subprocess, "Popen", side_effect=start):
                    self.check_result(mode, fake, wasm, artifact, config)
                self.assertFalse((root / "leak").exists(), "redirects must not receive a credential")
                owned_root = Path(spawned[0].args[spawned[0].args.index("--from") + 1]).parent
                self.assertFalse(owned_root.exists(), "owned Spin staging must be removed")
                if (root / "port").exists():
                    closed_by = time.monotonic() + 1
                    while True:
                        try:
                            with socket.create_connection(("127.0.0.1", int((root / "port").read_text())), timeout=0.2):
                                pass
                        except OSError:
                            break
                        self.assertLess(time.monotonic(), closed_by, "descendant listener must close")
                        time.sleep(0.01)
                self.assertEqual(len(spawned), 1)
                self.assertIsNotNone(spawned[0].returncode, "runner must reap its child")
                with self.assertRaises(ProcessLookupError):
                    os.kill(spawned[0].pid, 0)
            finally:
                for key, value in old.items():
                    if value is None: os.environ.pop(key, None)
                    else: os.environ[key] = value

    def check_result(self, mode, fake, wasm, artifact, config):
                if mode in ("success", "relative", "shim"):
                    self.assertEqual(loader.publish(os.path.relpath(fake) if mode == "relative" else str(fake), wasm, artifact, config, "geo", 2, 2)["objects"], 1)
                else:
                    with self.assertRaises((TimeoutError, OSError, ValueError)):
                        loader.publish(str(fake), wasm, artifact, config, "geo", 0.4 if mode == "readiness" else 2, 0.4)
    def test_foreign_listener_does_not_receive_credential(self):
        delivered = []
        class Foreign(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                delivered.append(self.headers.get("x-edgezero-loader-token"))
                self.send_response(200); self.end_headers()
            def log_message(self, *_): pass
        server = http.server.HTTPServer(("127.0.0.1", 0), Foreign)
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            self.run_case("success")
            self.assertEqual(delivered, [])
        finally:
            server.shutdown(); worker.join(); server.server_close()

    def test_symlink_dispatcher_keeps_invoked_name_and_caller_cwd(self): self.run_case("shim")
    def test_redirect_is_rejected_without_sending_token(self): self.run_case("redirect")
    def test_pin_is_validated(self): self.run_case("bad_pin")
    def test_counts_are_validated(self): self.run_case("bad_count")
    def test_boolean_count_is_rejected(self): self.run_case("bool_count")
    def test_exited_launcher_does_not_leave_listener(self): self.run_case("early_exit")
    def test_relative_executable_survives_temporary_cwd(self): self.run_case("relative")
    def test_success_stops_child(self): self.run_case("success")
    def test_readiness_timeout_stops_child(self): self.run_case("readiness")
    def test_publication_timeout_stops_child(self): self.run_case("publication")
    def test_total_deadline_stops_a_dripping_response(self): self.run_case("drip")

if __name__ == "__main__": unittest.main()

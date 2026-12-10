#!/usr/bin/env python3
"""Run a separate, authenticated loopback publisher and always stop its runtime."""
import argparse
import json
import math
import os
from pathlib import Path
import re
import secrets
import signal
import shutil
import subprocess
import tempfile
import threading
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise OSError("publication redirects are forbidden")


def signal_group(process, sig):
    try:
        os.killpg(process.pid, sig)
    except ProcessLookupError:
        pass
    except PermissionError:
        # macOS can report EPERM for a group containing only a killed zombie.
        # Reap our launcher; a still-running group must remain an error.
        if process.poll() is None:
            raise


def stop(process, killed=False):
    if killed:
        process.wait(timeout=5)
    signal_group(process, signal.SIGTERM)
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    # The trigger can outlive its launcher, including after a successful wait.
    signal_group(process, signal.SIGKILL)
    process.wait(timeout=5)


def expected_report(artifact):
    receipt = json.loads((artifact / "receipt.json").read_bytes())
    inventory = json.loads((artifact / "inventory.json").read_bytes())
    match = re.fullmatch(r"geo/v1/([0-9a-f]{64})/manifest", receipt["manifest_key"])
    digest = receipt["manifest_hash"]
    if (not match or not isinstance(inventory, list) or not inventory
            or not isinstance(digest, list) or len(digest) != 32
            or any(type(value) is not int or not 0 <= value <= 255 for value in digest)):
        raise ValueError("invalid artifact report identity")
    return len(inventory), match[1] + "@" + bytes(digest).hex()


def bound_address(startup):
    value = json.loads(startup)
    address = urllib.parse.urlsplit(value["base_url"])
    if (address.scheme != "http" or address.hostname != "127.0.0.1"
            or address.username is not None or address.password is not None
            or not address.port or address.path not in ("", "/")
            or address.query or address.fragment or not value.get("routes")):
        raise ValueError("invalid loader bound address")
    return f"http://127.0.0.1:{address.port}"


def publish(spin, wasm, artifact, runtime_config, store, readiness_timeout=30, publication_timeout=600):
    executable = shutil.which(spin)
    if executable is None:
        raise ValueError("Spin executable not found")
    # Keep a PATH shim's invoked name and the caller's project/version selection.
    spin = os.path.abspath(executable)
    wasm, artifact, runtime_config = (Path(value).resolve() for value in (wasm, artifact, runtime_config))
    if not wasm.is_file() or not artifact.is_dir():
        raise ValueError("build the loader and supply an artifact directory")
    if not all(math.isfinite(value) and value > 0 for value in (readiness_timeout, publication_timeout)):
        raise ValueError("deadlines must be finite and positive")
    config = tomllib.loads(runtime_config.read_text())
    binding = config.get("key_value_store", {}).get(store)
    if not binding:
        raise ValueError("runtime configuration must explicitly define the selected store")
    if binding.get("type") == "spin" and not Path(binding.get("path", "")).is_absolute():
        raise ValueError("local Spin storage requires an absolute database path")
    token = secrets.token_hex(32)
    with tempfile.TemporaryDirectory(prefix="geo-spin-loader-") as raw:
        root = Path(raw)
        shutil.copytree(artifact, root / "artifact")
        objects, pin = expected_report(root / "artifact")
        manifest = root / "spin.toml"
        template = Path(__file__).with_name("spin.template.toml").read_text()
        replacements = {"WASM": str(wasm), "STORE": store}
        manifest.write_text(re.sub(r"@LOADER_(WASM|STORE)@",
                                   lambda match: json.dumps(replacements[match[1]]), template))
        env = dict(os.environ, SPIN_VARIABLE_LOADER_TOKEN=token, SPIN_VARIABLE_LOADER_STORE=store)
        process = None
        timer = None
        expired = threading.Event()
        with (root / "runtime.log").open("wb") as log, (root / "startup.json").open("wb") as startup:
            try:
                process = subprocess.Popen(
                    [spin, "up", "--from", str(manifest), "--listen", "127.0.0.1:0",
                     "--format", "json", "--quiet", "--temp", str(root / "spin"),
                     "--state-dir", str(root / "state"), "--log-dir", str(root / "logs"),
                     "--disable-cache", "--runtime-config-file", str(runtime_config)],
                    env=env, stdout=startup, stderr=log, start_new_session=True,
                )
                ready_by = time.monotonic() + readiness_timeout
                while True:
                    if process.poll() is not None:
                        raise OSError("loader runtime exited before readiness")
                    if time.monotonic() >= ready_by:
                        raise TimeoutError("loader readiness deadline exceeded")
                    with (root / "startup.json").open("rb") as output:
                        data = output.read(65537)
                    if len(data) > 65536:
                        raise OSError("invalid loader startup report")
                    try:
                        address = bound_address(data)
                        break
                    except (json.JSONDecodeError, UnicodeDecodeError):
                        time.sleep(0.025)
                if process.poll() is not None:
                    raise OSError("loader runtime exited before publication")
                def expire():
                    expired.set()
                    signal_group(process, signal.SIGKILL)
                timer = threading.Timer(publication_timeout, expire)
                timer.daemon = True
                timer.start()
                request = urllib.request.Request(
                    address + "/publish", data=b"", method="POST",
                    headers={"x-edgezero-loader-token": token},
                )
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
                with opener.open(request, timeout=publication_timeout) as response:
                    payload = response.read(4097)
                    if len(payload) > 4096:
                        raise OSError("invalid publication report")
                    if expired.is_set():
                        raise TimeoutError("publication deadline exceeded")
                    if process.poll() is not None:
                        raise OSError("loader runtime exited during publication")
                    report = json.loads(payload)
                    if (not isinstance(report, dict)
                            or set(report) != {"objects", "written", "identical", "pin"}
                            or any(type(report[key]) is not int or report[key] < 0
                                   for key in ("objects", "written", "identical"))
                            or report["objects"] != objects
                            or report["written"] + report["identical"] != objects
                            or report["pin"] != pin):
                        raise ValueError("invalid publication report")
                    return report
            except Exception:
                if expired.is_set():
                    raise TimeoutError("publication deadline exceeded") from None
                raise
            finally:
                if timer is not None:
                    timer.cancel()
                    timer.join()
                if process is not None:
                    stop(process, expired.is_set())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--spin", default="spin")
    parser.add_argument("--wasm", type=Path, default=Path(__file__).parent / "target/wasm32-wasip2/release/geo_spin_loader.wasm")
    parser.add_argument("--artifact", type=Path, required=True)
    parser.add_argument("--runtime-config", type=Path, required=True)
    parser.add_argument("--store", required=True)
    parser.add_argument("--readiness-timeout", type=float, default=30)
    parser.add_argument("--publication-timeout", type=float, default=600)
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
    try:
        report = publish(args.spin, args.wasm, args.artifact, args.runtime_config, args.store,
                         args.readiness_timeout, args.publication_timeout)
        print(json.dumps(report, sort_keys=True))
    except KeyboardInterrupt:
        raise SystemExit(130) from None
    except TimeoutError:
        parser.exit(1, "loader readiness or publication deadline exceeded\n")
    except urllib.error.HTTPError as error:
        category = "authentication rejected" if error.code == 401 else "artifact publication or verification rejected"
        parser.exit(1, f"loader: {category}\n")
    except ValueError:
        parser.exit(1, "invalid loader configuration or publication report\n")
    except OSError:
        parser.exit(1, "loader runtime startup or transport failed\n")
    except Exception:
        parser.exit(1, "dataset publication failed\n")


if __name__ == "__main__":
    main()

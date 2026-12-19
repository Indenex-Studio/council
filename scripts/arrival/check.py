"""Run python3 scripts/arrival/check.py after npm ci. Requires Python Playwright and Chromium."""
from pathlib import Path
import shutil
import socket
import subprocess
import time

from playwright.sync_api import sync_playwright


def run(origin):
    failures = []
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=shutil.which("chromium"), chromium_sandbox=True)
        print("Chromium", browser.version)
        for view in ("project", "worker"):
            for scenario in ("short", "long", "reading"):
                page = browser.new_page(viewport={"width": 1280, "height": 800})
                page.set_default_timeout(15000)
                errors = []
                page.on("pageerror", lambda error: errors.append(str(error)))
                page.route("**/*", lambda route: route.continue_() if route.request.url.startswith(origin + "/") else route.abort())
                page.route(origin + "/src/main.ts*", lambda route: route.fulfill(
                    content_type="text/javascript", body='import "/scripts/arrival/fixture.js"'))

                # Drive the dev event bus without shipping a test hook.
                def mock_events(route):
                    response = route.fetch()
                    route.fulfill(response=response, body=response.text() + "\nexport { fire };\n")

                page.route(origin + "/src/lib/devmock.ts*", mock_events)
                try:
                    page.goto(f"{origin}/?view={view}")
                    page.wait_for_selector("main .scroll [data-item='row-39']")
                    page.locator("main .composer textarea").fill("Unsent draft")
                    metrics = page.evaluate("scenario => window.measureArrival(scenario)", scenario)
                    print(view, scenario, metrics, flush=True)
                    if errors:
                        print(view, scenario, errors, flush=True)
                    if errors or any(value > 1 for value in metrics.values()):
                        failures.append((view, scenario, errors or metrics))
                except Exception as error:
                    if errors:
                        raise RuntimeError(errors) from error
                    failures.append((view, scenario, str(error)))
                    print(view, scenario, error, flush=True)
                finally:
                    page.close()
        browser.close()
    if failures:
        raise SystemExit(f"{len(failures)} arrival checks failed (1 CSS px tolerance)")


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[2]
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    server = subprocess.Popen([root / "node_modules/.bin/vite", "--host", "127.0.0.1",
                               "--port", str(port), "--strictPort"], cwd=root)
    try:
        for _ in range(150):
            if server.poll() is not None:
                raise SystemExit("Vite failed to start")
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", port)) == 0:
                    break
            time.sleep(0.1)
        else:
            raise SystemExit("Vite startup timed out")
        run(f"http://127.0.0.1:{port}")
    finally:
        server.terminate()
        server.wait(timeout=10)

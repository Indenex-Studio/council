"""Run python3 scripts/search-jump/check.py after npm ci. Requires Python Playwright and Chromium."""
import asyncio
from pathlib import Path
import shutil
import socket
import subprocess
import time

from playwright.async_api import async_playwright


# Search words, the item they find, whose it is, and whether the chat has loaded it before the search.
JUMPS = [
    ("branch-6 ", "push-6", "notice", True),
    ("recent entry3.", "tail-3", "user", True),
    ("recent entry4.", "tail-4", "assistant", True),
    ("history entry11.", "row-11", "user", False),
    ("history entry12.", "row-12", "assistant", False),
]


async def jump(browser, origin, width, banner, query, item, role, loaded):
    case = f"{width}px {'banner' if banner else 'no banner'} {'loaded' if loaded else 'unloaded'} {role} {item}"
    page = await browser.new_page(viewport={"width": width, "height": 800})
    page.set_default_timeout(15000)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))

    async def local_only(route):
        await (route.continue_() if route.request.url.startswith(origin + "/") else route.abort())

    async def fixture(route):
        await route.fulfill(content_type="text/javascript", body='import "/scripts/search-jump/fixture.js"')

    await page.route("**/*", local_only)
    await page.route(origin + "/src/main.ts*", fixture)
    try:
        await page.goto(origin + ("/?banner" if banner else "/"))
        await page.wait_for_selector("main .scroll [data-item='tail-29']")
        if banner:
            await page.wait_for_selector("main .banner")
        await page.wait_for_timeout(300)
        metrics = await page.evaluate("args => window.measureJump(...args)", [query, item, role, loaded])
        print(case, metrics, flush=True)
        return not errors and all(value <= 1 for value in metrics.values())
    except Exception as error:
        print(case, errors or error, flush=True)
        return False
    finally:
        await page.close()


async def run(origin):
    async def width_cases(width):
        return [await jump(browser, origin, width, banner, *case) for banner in (False, True) for case in JUMPS]

    async with async_playwright() as pw:
        browser = await pw.chromium.launch(executable_path=shutil.which("chromium"))
        print("Chromium", browser.version)
        results = await asyncio.gather(*(width_cases(width) for width in (320, 390, 1100, 1440)))
        await browser.close()
    passed = [ok for cases in results for ok in cases]
    print(f"{sum(passed)} of {len(passed)} search jumps passed (1 CSS px tolerance)")
    if not all(passed):
        raise SystemExit(1)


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
        asyncio.run(run(f"http://127.0.0.1:{port}"))
    finally:
        server.terminate()
        server.wait(timeout=10)

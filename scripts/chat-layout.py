"""Run with Python Playwright and system Chromium against npx vite --port 1420."""
from shutil import which
from playwright.sync_api import sync_playwright


def measure(browser, width):
    page = browser.new_page(viewport={"width": width, "height": 900})
    page.goto("http://127.0.0.1:1420")
    page.wait_for_selector(".ask")
    page.evaluate("""async () => {
        if (window.__TAURI_INTERNALS__) throw Error("devmock only");
        const loaded = path => import(performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === path).name);
        const {app} = await loaded('/src/lib/state.svelte.ts');
        const {projects: p} = await loaded('/src/lib/projects.svelte.ts');
        const {api} = await loaded('/src/lib/api.svelte.ts');
        const snapshot = await api.projectChat("p1");
        snapshot.decisions = [];
        snapshot.items = Array.from({length: 24}, (_, i) =>
            ({...snapshot.items[i % 2 ? 2 : 0], id: "row" + i}));
        api.projectChat = async () => structuredClone(snapshot);
        window.fixture = {p, api, snapshot};
        app.view = {kind: "project", id: "p1", section: "chat"};
    }""")
    page.wait_for_selector('[data-item="row23"]')
    result = page.evaluate(r"""async () => {
        const {p, api, snapshot} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const $ = selector => document.querySelector(selector);
        const scroll = $(".chat .scroll"), input = $(".composer textarea");
        const geometry = () => [input, $(".composer"), $(".sidebar")].flatMap(el => {
            const {x,y,width,height} = el.getBoundingClientRect();
            return [x,y,width,height];
        });
        const event = e => p.onEvent({thread_id:"c1", ...e});
        await document.fonts.ready;
        await frame();
        event({kind:"delta", text:"MARKER\n\n" + "Streaming paragraph.\n\n".repeat(60)});
        await frame();
        const anchor = () => [...scroll.querySelectorAll(".assistant .md")].at(-1)
            .getBoundingClientRect().top - scroll.getBoundingClientRect().top;
        const start = anchor();
        input.focus();
        input.value = "draft";
        input.dispatchEvent(new Event("input"));
        input.setSelectionRange(2, 2);
        const rect = geometry();
        let movement = 0, lost = false, drift = 0;
        const sample = async () => {
            await frame();
            movement = Math.max(movement, ...geometry().map((x,i) => Math.abs(x-rect[i])));
            lost ||= document.activeElement !== input || input.selectionStart !== 2 || input.value !== "draft";
            drift = Math.max(drift, Math.abs(anchor()-start));
        };
        for (const text of ["~~~js\n", "x".repeat(600), "\n~~~\n", "more\n\n".repeat(25)]) {
            event({kind:"delta", text});
            await sample();
        }
        const item = {...snapshot.items.at(-1), id:"finished", text:p.chatLive.c1};
        snapshot.items.push(item);
        let release;
        api.projectChat = () => new Promise(resolve => release = () => resolve(structuredClone(snapshot)));
        event({kind:"item", item});
        event({kind:"status", status:"idle"});
        await sample();
        const copies = () => scroll.innerText.split("MARKER").length - 1;
        const pending = copies();
        for (let i=0; !release && i<90; i++) await frame();
        release();
        await sample();
        const final = copies();
        scroll.scrollTop = scroll.scrollHeight - scroll.clientHeight - 90;
        await frame();
        const before = scroll.scrollTop;
        event({kind:"delta", text:"Next\n\n".repeat(25)});
        await frame();
        return {start, movement, lost, drift, pending, final, reading: scroll.scrollTop-before};
    }""")
    print(width, result, flush=True)
    page.close()
    return result


with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=which("chromium"))
    results = [measure(browser, width) for width in (1440, 720)]
    browser.close()
    for r in results:
        assert 0 <= r["start"] <= 80 and r["drift"] <= 1
        assert r["movement"] <= 1 and not r["lost"]
        assert r["pending"] == r["final"] == 1 and abs(r["reading"]) <= 1

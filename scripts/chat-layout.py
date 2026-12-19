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
        const {projects} = await loaded("/src/lib/projects.svelte.ts");
        const {fire} = await loaded("/src/lib/devmock.ts");
        const emit = e => fire("thread-event", e);
        const {api} = await loaded('/src/lib/api.svelte.ts');
        const snapshot = await api.projectChat("p1");
        snapshot.decisions = [];
        snapshot.coordinator.status = "working";
        snapshot.has_older = true;
        snapshot.items = Array.from({length: 24}, (_, i) =>
            ({...snapshot.items[i % 2 ? 2 : 0], id: "row" + i, created_at:i}));
        api.projectChat = async () => structuredClone(snapshot);
        const {chat} = await loaded("/src/lib/chat.svelte.ts");
        const worker = await api.threadGet("t1");
        worker.items = snapshot.items.slice(0,20).map(i => ({...i, thread_id:"t1"}));
        api.threadGet = async () => structuredClone(worker);
        window.fixture = {projects, emit, api, snapshot, app, chat};
        app.view = {kind: "project", id: "p1", section: "chat"};
    }""")
    page.wait_for_selector('[data-item="row23"]')
    result = page.evaluate(r"""async () => {
        const {emit, api, snapshot, app} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const $ = selector => document.querySelector(selector);
        const scroll = $(".chat .scroll"), input = $(".composer textarea");
        const geometry = () => [input, $(".composer"), $(".sidebar")].flatMap(el => {
            const {x,y,width,height} = el.getBoundingClientRect();
            if (el === input && document.elementFromPoint(x+width/2, y+height/2) !== input)
                throw Error("Composer input obscured");
            return [x,y,width,height];
        });
        const event = e => emit({thread_id:"c1", ...e});
        await document.fonts.ready;
        await frame();
        const older = [...scroll.querySelectorAll("button")].find(b => b.textContent.includes("Load older"));
        if (older) {
            older.click();
            await frame();
            scroll.dispatchEvent(new Event("latest"));
        }
        // Scroll events run after this task. The first delta can extend the
        // transcript before the event for reaching its old bottom is delivered.
        scroll.scrollTop -= 90;
        await frame();
        scroll.scrollTop = scroll.scrollHeight;
        event({kind:"delta", text:"MARKER\n\n" + "Streaming paragraph.\n\n".repeat(60)});
        await frame();
        const anchor = () => [...scroll.querySelectorAll(".assistant .md")].at(-1)
            .getBoundingClientRect().top - scroll.getBoundingClientRect().top;
        const start = anchor();
        const screenY = start + scroll.getBoundingClientRect().top;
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
            drift = Math.max(drift, Math.abs(anchor()-start),
                Math.abs(anchor()+scroll.getBoundingClientRect().top-screenY));
        };
        for (const text of ["~~~js\n", "x".repeat(600), "\n~~~\n", "more\n\n".repeat(25)]) {
            event({kind:"delta", text});
            await sample();
        }
        const item = {...snapshot.items.at(-1), id:"finished", created_at:30, text:"MARKER\n\n" + "Streaming paragraph.\n\n".repeat(60) + "~~~js\n" + "x".repeat(600) + "\n~~~\n" + "more\n\n".repeat(25)};
        fixture.projects.workers = [];
        await sample();
        snapshot.items.push(item);
        snapshot.coordinator.status = "idle";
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
        const reading = scroll.scrollTop-before;
        // Later image decode and tool insertion above the visible row.
        const y = () => $('[data-item="finished"] .md').getBoundingClientRect().top;
        const prevY = y();
        const img = new Image();
        img.src = "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="100" height="85"/>');
        $('[data-item="row0"]').append(img);
        await img.decode();
        const tool = {...item, id:"tool", kind:"tool", created_at:1, label:"command", text:"tool"};
        snapshot.items.splice(2, 0, tool);
        api.projectChat = async () => structuredClone(snapshot);
        event({kind:"item", item:tool});
        await new Promise(resolve => setTimeout(resolve, 220));
        await frame();
        const reflow = y()-prevY;
        $(".jump [title='Latest']").click();
        await frame();
        const latest = scroll.scrollHeight-scroll.clientHeight-scroll.scrollTop;
        const arrived = new Promise((resolve, reject) => {
            const timeout = setTimeout(() => reject(Error("Jump did not settle")), 4000);
            scroll.addEventListener("scrollend", () => {
                clearTimeout(timeout);
                resolve();
            }, {once:true});
        });
        $(".jump [title='Your previous message']").click();
        await arrived;
        await frame();
        const jumped = scroll.scrollTop;
        event({kind:"delta", text:"more\n\n".repeat(20)});
        await frame();
        const navigation = scroll.scrollTop-jumped;
        const box = $(".composer").getBoundingClientRect();
        const clipped = Math.max(0, box.bottom - innerHeight);
        // Revisit the project while its previous request is still unresolved.
        const project = {kind:"project", id:"p1", section:"chat"};
        const leave = async () => { app.view = {kind:"ask"}; await frame(); };
        const visit = async () => { app.view = project; await frame(); };
        const relativeY = () => $('[data-item="row22"]').getBoundingClientRect().top -
            $(".chat .scroll").getBoundingClientRect().top;
        const beforeVisit = relativeY();
        await leave();
        let old;
        api.projectChat = () => new Promise(resolve => old = resolve);
        await visit();
        const warm = !!$('[data-item="finished"]');
        const cachedY = warm ? relativeY() : null;
        await leave();
        api.projectChat = async () => structuredClone(snapshot);
        await visit();
        old({...snapshot, items:[]});
        await frame();
        const restored = !!$('[data-item="finished"]') && (!older || (warm && Math.abs(cachedY-beforeVisit)<=1));
        return {start, movement, lost, drift, pending, final, reading, reflow, latest,
            navigation, clipped, restored, cachedY, beforeVisit, jumped: jumped < before};
    }""")
    print(width, result, flush=True)
    surfaces = page.evaluate(r"""async () => {
        const {app, emit, chat} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const results = {};
        for (const kind of ["ask","group","thread"]) {
            const worker = kind === "thread";
            const user = {speaker:"user", label:"You", status:"done", text:"Question", created_at:1};
            const answer = {...user, speaker:"seat", label:"Claude", text:"answer"};
            if (worker) {
                app.view = {kind, id:"t1"};
                for (let i=0; !document.querySelector(".thread .scroll") && i<90; i++) await frame();
            } else {
                app.view = {kind:"ask"};
                chat.view = {chat:{id:kind, kind, title:"Test"}, seats:[], messages:
                    Array.from({length:10}, (_, exchange) => [
                        {...user, id:"q"+exchange, exchange}, {...answer, id:"a"+exchange, exchange}
                    ]).flat()};
            }
            await frame();
            const s = document.querySelector("." + kind + " .scroll");
            const composer = s.parentElement.querySelector("textarea");
            const text = "Paragraph\n\n".repeat(55);
            if (worker) emit({kind:"delta", thread_id:"t1", text});
            else {
                chat.view = {...chat.view, messages:[...chat.view.messages, {...user, id:"q", exchange:11}, {...answer, id:"a", exchange:11, status:"running"}]};
                chat.live.a = text;
            }
            await frame();
            const selector = worker ? ".assistant:last-of-type" : '[data-item="' + (kind==="ask"?"q":"a") + '"]';
            const pos = () => (worker ? Array.from(s.querySelectorAll(".assistant")).at(-1) : s.querySelector(selector))
                .getBoundingClientRect().top - s.getBoundingClientRect().top;
            const start = pos();
            const screenY = s.getBoundingClientRect().top + start;
            composer.focus();
            composer.value = "typing";
            composer.dispatchEvent(new Event("input"));
            composer.setSelectionRange(1, 1);
            const y = composer.getBoundingClientRect().top;
            if (worker) emit({kind:"delta", thread_id:"t1", text:"extra"});
            else chat.live.a += "extra";
            await frame();
            if (worker) emit({kind:"item", thread_id:"t1",
                item:{kind:"assistant", thread_id:"t1", id:"result", text:text+"extra"}});
            else chat.view = {...chat.view, messages:chat.view.messages.map(m =>
                m.id==="a" ? {...m, status:"done", text:text+"extra"} : m)};
            await frame();
            results[kind] = {start, drift:pos()+s.getBoundingClientRect().top-screenY, movement:composer.getBoundingClientRect().top-y,
                focus:document.activeElement===composer && composer.selectionStart===1};
        }
        return results;
    }""")
    print(width, surfaces, flush=True)
    for surface in surfaces.values():
        assert abs(surface["start"]-12) <= 1 and abs(surface["drift"]) <= 1
        assert abs(surface["movement"]) <= 1 and surface["focus"]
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
        assert abs(r["reflow"]) <= 1 and abs(r["latest"]) <= 1 and r["clipped"] == 0
        assert r["restored"] and r["jumped"] and abs(r["navigation"]) <= 1

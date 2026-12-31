"""Run with Python Playwright and system Chromium against npx vite --port 1420."""
from shutil import which
import asyncio
from playwright.async_api import async_playwright


async def setup(browser, width):
    page = await browser.new_page(viewport={"width": width, "height": 900})
    # The fixture finds the app's modules in this list, which Chromium stops filling at 250 entries.
    await page.add_init_script("performance.setResourceTimingBufferSize(5000)")

    async def type_draft(text, caret):
        await page.keyboard.press("Control+a")
        await page.keyboard.press("Backspace")
        await page.keyboard.type(text)
        await page.keyboard.press("Home")
        for _ in range(caret):
            await page.keyboard.press("ArrowRight")

    await page.expose_function("typeDraft", type_draft)
    await page.goto("http://127.0.0.1:1420")
    await page.wait_for_selector(".ask")
    await page.evaluate("""async () => {
        if (window.__TAURI_INTERNALS__) throw Error("devmock only");
        const loaded = path => import(performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === path).name);
        const {app} = await loaded('/src/lib/state.svelte.ts');
        const {projects} = await loaded("/src/lib/projects.svelte.ts");
        const {fire} = await loaded("/src/lib/devmock.ts");
        const emit = e => {
            const seat = [snapshot.coordinator, snapshot.reviewer, worker.thread].find(t => t.id === e.thread_id);
            fire("thread-event", {generation:seat.generation, account_id:seat.account_id, project_id:seat.project_id, ...e});
        };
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
        window.fixture = {projects, emit, api, snapshot, app, chat, worker, typed:0};
        document.addEventListener("input", e => {
            if (e.isTrusted && e.bubbles && e.target instanceof HTMLTextAreaElement) fixture.typed++;
        });
        app.view = {kind: "project", id: "p1", section: "chat"};
    }""")
    await page.wait_for_selector('[data-item="row23"]')
    return page


async def large_shrink(browser, width):
    page = await setup(browser, width)
    await page.set_viewport_size({"width": width, "height": 1200})
    await page.add_style_tag(content="""
        .chat .scroll { flex: none !important; height: 600px !important; padding: 0 !important; gap: 0 !important; }
        .chat .scroll > * { display: none !important; }
        /* Fixed history survives eviction of older rows from the timeline cache. */
        .chat .scroll::before { content: ""; flex: 0 0 1000px; }
        .chat .scroll > .assistant:is(.live,[data-item^=case]) {
            display: block !important; height: 2000px !important;
        }
        .chat .scroll > [data-item^=case][data-seat=c1] { height: var(--final) !important; }
        .chat .scroll > :is([data-item],.live) { box-sizing: border-box; flex: none; margin: 0; overflow: hidden; }
    """)
    samples = await page.evaluate(r"""async () => {
        const {snapshot, emit} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const settle = async () => { await new Promise(resolve => setTimeout(resolve, 250)); await frame(); };
        snapshot.reviewer_running = true;
        snapshot.reviewer.status = "working";
        emit({kind:"status",thread_id:"r1",status:"working"});
        await settle();
        const s = document.querySelector(".chat .scroll");
        const samples = [];
        for (const shrink of [1000,1500]) for (const first of ["c1","r1"])
        for (const timing of ["before","pending","after"]) for (const separate of [false,true]) {
            const round = samples.length;
            const prefix = "case"+round+"-";
            // Keep only this pair in the fixed geometry, even after a snapshot.
            const style = document.createElement("style");
            style.textContent = '.chat .scroll > .assistant[data-item^=case]:not([data-item^="'+prefix+'"]) {display:none !important}';
            document.querySelector("#current-pair")?.remove();
            style.id = "current-pair";
            document.head.append(style);
            s.style.setProperty("--final", (2000-shrink)+"px");
            await frame();
            s.dispatchEvent(new Event("latest"));
            const replies = {};
            for (const thread_id of ["c1","r1"]) {
                const text = Array.from({length:40}, (_,i)=>thread_id+" line "+i).join("\n\n");
                replies[thread_id] = {kind:"assistant", thread_id, id:prefix+thread_id, text, created_at:100+round*2};
                emit({kind:"delta",thread_id,text});
                await frame();
            }
            const edge = s.getBoundingClientRect().top;
            const reviewer = () => {
                const rows = s.querySelectorAll('.assistant:is(.live,[data-item^="'+prefix+'"])[data-seat=r1]');
                if (rows.length !== 1) throw Error("Missing or duplicated reviewer");
                return rows[0];
            };
            const y = () => reviewer().getBoundingClientRect().top-edge;
            if (s.clientHeight!==600 || s.scrollHeight!==5000 || Math.abs(y()+s.scrollTop-3000)>1)
                throw Error("Wrong geometry "+[s.clientHeight,s.scrollHeight,y()+s.scrollTop]);
            // Delay delivery to the controller until ResizeObserver has run.
            let queued = false;
            const hold = e => { queued = true; e.stopImmediatePropagation(); };
            if (timing==="after") s.addEventListener("scroll",hold,true);
            s.scrollTop = 3510;
            if (timing==="before") await frame();
            const glyph = p => {
                const range = document.createRange();
                range.setStart(p.firstChild,0);
                range.setEnd(p.firstChild,1);
                return range.getBoundingClientRect().top-edge;
            };
            const line = [...reviewer().querySelectorAll("p")].findIndex(p => glyph(p)>=0);
            const lineY = () => glyph(reviewer().querySelectorAll("p")[line]);
            const initial = lineY();
            if (initial>60 || Math.abs(y()+510)>1) throw Error("Invalid initial reading position");
            const finish = thread_id => {
                const item = {...replies[thread_id], created_at:100+snapshot.items.length};
                if (thread_id==="c1") item.text = item.text.slice(0,60);
                snapshot.items.push(item);
                emit({kind:"item",thread_id,item});
            };
            let drift = 0;
            const measure = async () => {
                await frame();
                if (timing==="after" && queued) {
                    s.removeEventListener("scroll",hold,true);
                    s.dispatchEvent(new Event("scroll"));
                }
                drift = Math.max(drift, Math.abs(lineY()-initial), Math.abs(y()+510));
            };
            finish(first);
            if (separate) await measure();
            finish(first==="c1"?"r1":"c1");
            await measure();
            await settle();
            await measure();
            if (timing==="after" && !queued) throw Error("Missing queued scroll");
            if (s.scrollHeight!==5000-shrink) throw Error("Unexpected final height "+s.scrollHeight);
            samples.push({shrink,first,timing,separate,drift});
        }
        return samples;
    }""")
    await page.close()
    print(width, "large shrink", len(samples), "worst", max(samples, key=lambda s:s["drift"]),
          "drift", [s["drift"] for s in samples], flush=True)
    assert len(samples) == 24 and all(s["drift"] <= 1 for s in samples)


async def first_lines(browser, width):
    page = await setup(browser, width)
    lines = await page.evaluate(r"""async () => {
        const {app, snapshot, worker, emit} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const settle = async () => { await new Promise(resolve => setTimeout(resolve, 300)); await frame(); };
        await document.fonts.ready;
        const result = {};
        for (const kind of ["short-project","project","worker"]) {
            const project = kind !== "worker";
            const long = kind === "project";
            const view = project ? snapshot : worker;
            const seat = project ? snapshot.coordinator : worker.thread;
            seat.status = "working";
            if (long) emit({kind:"status", thread_id:seat.id, status:"working"});
            if (!project) app.view = {kind:"thread", id:"t1"};
            await settle();
            const s = document.querySelector(project ? ".chat .scroll" : ".thread .scroll");
            const composer = s.parentElement.querySelector("textarea");
            composer.focus();
            s.dispatchEvent(new Event("latest"));
            await frame();
            const thread_id = seat.id;
            const marker = "First line " + kind;
            const text = marker + (long ? "\n\nBody paragraph".repeat(60) : "");
            emit({kind:"delta", thread_id, text:marker});
            await frame();
            if (long) {
                for (let i=0; i<60; i+=3) {
                    emit({kind:"delta", thread_id, text:"\n\nBody paragraph".repeat(3)});
                    await frame();
                }
            }
            await frame();
            const sample = () => {
                const rows = [...s.querySelectorAll(".assistant .md")].filter(el => el.textContent.startsWith(marker));
                if (rows.length !== 1) throw Error(kind+" copies "+rows.length);
                const row = rows[0].closest(".assistant");
                const controls = row.querySelector(project ? ".who" : ".mact");
                const buttons = controls.querySelectorAll("button");
                if (buttons.length < (project ? 3 : 2) || !controls.offsetHeight ||
                    [...buttons].some(b => !b.offsetHeight ||
                        (getComputedStyle(b).visibility === "hidden") !== row.matches(".live")))
                    throw Error("Missing or misplaced action controls in "+kind);
                const node = document.createTreeWalker(rows[0], NodeFilter.SHOW_TEXT).nextNode();
                const range = document.createRange();
                range.setStart(node,0);
                range.setEnd(node,1);
                const y = range.getBoundingClientRect().top;
                const bounds = s.getBoundingClientRect();
                if (y < bounds.top || y >= bounds.bottom) throw Error("First line offscreen");
                return {y, box:row.getBoundingClientRect().top, composer:composer.getBoundingClientRect().top, working:!!s.querySelector(".working"),
                    live:!!rows[0].closest(".live"), focus:document.activeElement===composer};
            };
            const live = sample();
            const item = {kind:"assistant", thread_id, id:kind+"-final", text, created_at:100+view.items.length, data:null};
            view.items.push(item);
            emit({kind:"item", thread_id, item});
            await frame();
            const final = sample();
            await settle();
            const saved = sample();
            seat.status = "idle";
            emit({kind:"status", thread_id, status:"idle"});
            await frame();
            // Standalone project status can wait for the scheduled snapshot.
            for (let i=0; s.querySelector(".working") && i<90; i++) await frame();
            const idle = sample();
            await settle();
            const settled = sample();
            result[kind] = [live,final,saved,idle,settled];
        }
        return result;
    }""")
    await page.close()
    print(width, lines, flush=True)
    for samples in lines.values():
        assert [s["live"] for s in samples] == [True,False,False,False,False]
        assert [s["working"] for s in samples] == [False,True,True,False,False]
        assert all(s["focus"] and s["composer"] == samples[0]["composer"] for s in samples)
        for key in ("box", "y"):
            assert max(s[key] for s in samples) - min(s[key] for s in samples) <= 1


async def measure(browser, width):
    page = await setup(browser, width)
    result = await page.evaluate(r"""async () => {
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
        await typeDraft("draft", 2);
        if (fixture.typed < 5) throw Error("Missing trusted bubbling input");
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
    surfaces = await page.evaluate(r"""async () => {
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
            const count = fixture.typed;
            await typeDraft("typing", 1);
            if (fixture.typed-count < 6) throw Error("Missing keyboard input for "+kind);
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
                focus:document.activeElement===composer && composer.selectionStart===1 && composer.value==="typing"};
            if (kind==="ask") {
                const answerTop = () => [...s.querySelectorAll(".panels")].at(-1);
                const y = () => answerTop().getBoundingClientRect().top - s.getBoundingClientRect().top;
                s.scrollTop += y() + 610;
                await frame();
                const before = y();
                const v = chat.view;
                chat.view = {...v, chat:{...v.chat, id:"other"}, messages:v.messages.slice(0,2)};
                await frame();
                // Change height above the anchor to rule out restoring a raw scrollTop.
                chat.view = {...v, messages:v.messages.map(m =>
                    m.id==="q0" ? {...m, text:"prefix\n\n".repeat(8)} : m)};
                await frame();
                results.ask.nested = y()-before;
            }
        }
        return results;
    }""")
    print(width, surfaces, flush=True)
    seats = await page.evaluate(r"""async () => {
        const {app, snapshot, emit} = fixture;
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const settle = async () => { await new Promise(resolve => setTimeout(resolve, 230)); await frame(); };
        snapshot.reviewer_running = true;
        app.view = {kind:"project", id:"p1", section:"chat"};
        await settle();
        const s = document.querySelector(".chat .scroll");
        const input = document.querySelector(".chat textarea");
        for (const thread_id of ["c1","r1"]) emit({kind:"status", thread_id, status:"idle"});
        await settle();
        // Idle snapshots retire stale live rows. Both synthetic seats are now streaming.
        snapshot.coordinator.status = snapshot.reviewer.status = "working";
        for (const thread_id of ["c1","r1"]) emit({kind:"status", thread_id, status:"working"});
        await settle();
        const samples = [];
        // A long reply permits an unambiguous manual read 510px into it.
        // Exercise each seat as the short sibling, including a bottom-clamped
        // reviewer whose first line cannot yet reach the usual 12px inset.
        const cases = [];
        for (const short of ["r1","c1",null]) {
            for (const layout of ["same","separate"]) for (const first of ["r1","c1"]) {
                cases.push({short,layout,first,reading:"auto",pending:false});
                for (const reading of ["c1","r1"]) {
                    if (reading === short) continue;
                    for (const pending of [true,false]) cases.push({short,layout,first,reading,pending});
                    if (!short) cases.push({short,layout,first,reading,pending:true,shrink:true});
                }
            }
        }
        for (const scenario of cases) {
            const {short,layout,first,reading,pending} = scenario;
            const round = samples.length;
            const replies = {};
            s.dispatchEvent(new Event("latest"));
            await frame();
            input.focus();
            const auto = reading==="auto";
            const typing = !auto && !pending;
            if (typing) await typeDraft("compose", 3);
            const held = s.scrollTop;
            for (const thread_id of ["c1","r1"]) {
                const id = thread_id+"-reply-"+round+"!";
                const text = thread_id===short ? id : id+"\n\n"+"streaming text\n\n".repeat(55);
                replies[thread_id] = {kind:"assistant", thread_id, id, text, label:"Seat", data:null};
                emit({kind:"delta", thread_id, text});
                await frame();
            }
            const typingDrift = typing ? s.scrollTop-held : 0;
            const marker = replies[auto ? "r1" : reading].id;
            const y = () => {
                const rows = [...s.querySelectorAll(".assistant .md")].filter(el => el.textContent.includes(marker));
                if (rows.length!==1) throw Error("Expected one copy of "+marker);
                return rows[0].getBoundingClientRect().top;
            };
            if (!auto) s.scrollTop += y()-s.getBoundingClientRect().top+510;
            // Pending cases must finish within the scrollTop assignment's task.
            if (!pending) await frame();
            const before = y();
            const start = before-s.getBoundingClientRect().top;
            const validStart = auto
                ? short==="r1" ? start > 80 && start < s.clientHeight : start >= 0 && start <= 80
                : Math.abs(start+510) <= 1;
            if (!validStart) throw Error("Wrong initial anchor: "+JSON.stringify({scenario,start}));
            let drift = 0;
            const finish = id => {
                const item = {...replies[id], created_at:100+snapshot.items.length};
                if (scenario.shrink) item.text = item.text.slice(0, -80);
                snapshot.items.push(item);
                emit({kind:"item", thread_id:id, item});
            };
            const measureFinish = async () => {
                await frame();
                drift = Math.max(drift, Math.abs(y()-before));
                await settle();
                drift = Math.max(drift, Math.abs(y()-before));
            };
            // The same-layout case must emit both finals synchronously, with
            // no DOM reads, microtask or frame between them.
            finish(first);
            if (layout==="separate") await measureFinish();
            finish(first==="c1"?"r1":"c1");
            await measureFinish();
            samples.push({...scenario,start,drift,typingDrift,focus:document.activeElement===input &&
                (!typing || (input.selectionStart===3 && input.value==="compose"))});
        }
        return samples;
    }""")
    for mode in ("same", "separate"):
        batch = [row for row in seats if row["layout"] == mode]
        print(width, mode, len(batch), "worst", max(batch, key=lambda row: row["drift"]),
              "pending", max(row["drift"] for row in batch if row["pending"]),
              "short reviewer", next(row for row in batch if row["short"]=="r1" and row["reading"]=="auto"),
              flush=True)
    assert abs(surfaces["ask"]["nested"]) <= 1
    assert len(seats) == 52
    for sample in seats:
        assert sample["drift"] <= 1 and abs(sample["typingDrift"]) <= 1 and sample["focus"]
    for surface in surfaces.values():
        assert abs(surface["start"]-12) <= 1 and abs(surface["drift"]) <= 1
        assert abs(surface["movement"]) <= 1 and surface["focus"]
    await page.close()
    return result


async def finish(browser, width):
    """End a reply in Ask and group chats through the real events, with the final snapshot before or after "finished".

    The event drops the live text at once, so the reader's selection, focus and sideways scroll stay only if the
    snapshot was read first. In both orders the finished reply is shown once and the draft stays."""
    page = await setup(browser, width)
    results = await page.evaluate(r"""async () => {
        const {app, chat, api} = fixture;
        const {fire} = await import(performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/lib/devmock.ts").name);
        const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const results = [];
        app.view = {kind:"ask"};
        for (const kind of ["ask","group"]) for (const order of ["snapshot first","event first"]) {
            const id = kind + results.length;
            const live = "Keep this selected\n\n~~~js\n" + "wide ".repeat(400) + "\n~~~\n\nThe end.", final = live + " Last words.";
            const row = {chat_id:id, speaker:"seat", seat_id:"s", label:"Claude", status:"running", text:"", exchange:1, created_at:1, elapsed_ms:null, error:null};
            let done = false, release;
            const gate = {promise:Promise.resolve()};
            api.chatGet = async () => {
                await gate.promise;
                return {chat:{id, kind, title:"Test", project_id:null, association_generation:1, created_at:1, updated_at:1},
                    seats:[{id:"s", chat_id:id, backend:"claude", account_id:"a1", label:"Claude", role:kind, session_id:null}],
                    messages:[{...row, id:"q", speaker:"user", seat_id:null, status:"done", text:"Question"},
                        done ? {...row, id:"a", status:"done", text:final} : {...row, id:"a"}, {...row, id:"b"}],
                    revision:id + done, unchanged:false, running_group:false, has_older:false, latest_summary:null, has_answer:false};
            };
            const send = (kind, message_id, text) => fire("chat-event", {kind, chat_id:id, message_id, text});
            await chat.open(id);
            for (const m of ["a","b"]) send("delta", m, live);
            await frame();
            const md = () => document.querySelector('[data-item="a"] .md');
            const field = document.querySelector("textarea");
            field.value = "my draft"; field.dispatchEvent(new Event("input", {bubbles:true}));
            const pre = md().querySelector("pre"), copy = md().querySelector("button.codecopy");
            pre.scrollLeft = 300;
            getSelection().selectAllChildren(md().querySelector("p"));
            copy.focus();
            await frame();
            if (pre.scrollLeft !== 300 || document.activeElement !== copy) throw Error("Could not set up the reader's state");
            done = true;
            if (order === "snapshot first") { send("changed", ""); await frame(); await frame(); }
            gate.promise = new Promise(resolve => { release = resolve; });
            send("finished", "a");
            await new Promise(resolve => setTimeout(resolve, 300));
            const waiting = md() ? "reply" : document.querySelector('[data-item="a"]').innerText.includes("Thinking") ? "thinking" : "nothing";
            release();
            for (let k = 0; k < 100 && !md()?.innerText.trim().endsWith("Last words."); k++) await frame();
            results.push({kind, order, waiting, done:md().innerText.trim().endsWith("The end. Last words."), copies:document.querySelectorAll('[data-item="a"] .md').length,
                same:md().querySelector("pre") === pre, scrolled:md().querySelector("pre").scrollLeft, focus:document.activeElement === copy,
                selected:getSelection().toString().trim(), draft:document.querySelector("textarea").value});
        }
        return results;
    }""")
    await page.close()
    print(width, results, flush=True)
    for r in results:
        assert r["done"] and r["copies"] == 1 and r["draft"] == "my draft"
        if r["order"] == "snapshot first":
            assert r["waiting"] == "reply" and r["same"] and r["focus"]
            assert r["scrolled"] == 300 and r["selected"] == "Keep this selected"
        else:
            assert r["waiting"] == "thinking" and not r["same"]


async def main():
    async with async_playwright() as pw:
        browser = await pw.chromium.launch(executable_path=which("chromium"))
        await asyncio.gather(*(first_lines(browser, width) for width in (1440, 720)))
        await asyncio.gather(*(large_shrink(browser, width) for width in (1440, 720)))
        await asyncio.gather(*(finish(browser, width) for width in (1440, 720)))
        results = await asyncio.gather(*(measure(browser, width) for width in (1440, 720)))
        await browser.close()
    for r in results:
        assert 0 <= r["start"] <= 80 and r["drift"] <= 1
        assert r["movement"] <= 1 and not r["lost"]
        assert r["pending"] == r["final"] == 1 and abs(r["reading"]) <= 1
        assert abs(r["reflow"]) <= 1 and abs(r["latest"]) <= 1 and r["clipped"] == 0
        assert r["restored"] and r["jumped"] and abs(r["navigation"]) <= 1


asyncio.run(main())

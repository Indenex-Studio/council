"""Run with Python Playwright and Chromium against npm run dev (mock data only)."""
from shutil import which

from playwright.sync_api import sync_playwright

SAMPLE = ("Readable prose. " * 80 + "\n\n~~~\n" + "x" * 500 + "\n~~~\n\n"
          + "|Column" * 18 + "|\n" + "|---" * 18 + "|\n" + "|long_identifier" * 18 + "|")


def composer_geometry(page, root):
    # Measure before any clicks, focus changes or scrolling. Also catch clipping by
    # ancestors and controls obscured by another layer inside the window.
    return page.locator(root).evaluate("""el => {
        const box = el.querySelector('.composer, .controls');
        const pane = el.getBoundingClientRect();
        for (const node of [el, el.parentElement, document.documentElement]) {
            if (node.scrollTop || node.scrollHeight > node.clientHeight + 1)
                throw Error('Outer scroll on ' + node.className);
        }
        for (const node of [box, box.querySelector('textarea'), box.querySelector('.primary')]) {
            const r = node.getBoundingClientRect();
            if (!r.width || !r.height || r.left < pane.left || r.right > pane.right + 1 ||
                r.top < pane.top || r.bottom > Math.min(innerHeight, pane.bottom) + 1 ||
                !node.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2)))
                throw Error('Composer clipped or obscured: ' + JSON.stringify(r));
        }
        return box.getBoundingClientRect().toJSON();
    }""")


def check_menu(page, edge):
    trigger = page.locator(".chat .more")
    # Both cases have multiple header rows. Locate the actual trigger after wrapping.
    position = trigger.evaluate("""button => {
        const header = button.closest('header').getBoundingClientRect();
        const r = button.getBoundingClientRect();
        return [header.height, (r.x + r.width / 2 - header.x) / header.width];
    }""")
    assert position[0] > 55 and (position[1] < .2 if edge == "left" else position[1] > .7), position
    trigger.click()
    actions = page.get_by_role("menuitem")
    assert actions.count() >= 2
    for action in actions.all():
        assert action.evaluate("""node => {
            const pane = node.closest('.chat').getBoundingClientRect();
            const r = node.getBoundingClientRect();
            return r.left >= pane.left && r.right <= pane.right && r.top >= pane.top &&
                r.bottom <= pane.bottom && node.scrollWidth <= node.clientWidth &&
                [r.left + 3, r.right - 3].every(x =>
                    node.contains(document.elementFromPoint(x, r.top + r.height / 2)));
        }"""), action.text_content()
        action.click(trial=True)
    page.mouse.click(5, 5)
    page.wait_for_selector(".chat .menu", state="hidden")


def check_stream(page, root):
    before = composer_geometry(page, root)
    timeline = page.locator(root + " .scroll")
    # End the initial load pin like a reader using the wheel. Only the transcript moves.
    timeline.dispatch_event("wheel")
    timeline.evaluate("s => s.scrollTop = s.scrollHeight")
    for lines in (1, 3, 10, 40, 80):
        page.evaluate("""lines => {
            const text = 'Streaming a reply.\\n\\n'.repeat(lines);
            if (state.view.kind === 'project') projects.chatLive.c1 = text;
            else projects.live = text;
        }""", lines)
        page.wait_for_selector(root + " .assistant.live")
        assert composer_geometry(page, root) == before
    start = timeline.evaluate("""s => s.querySelector('.assistant.live').getBoundingClientRect().top
        - s.getBoundingClientRect().top""")
    assert 0 <= start <= 20, start
    timeline.evaluate("s => s.scrollTop = 0")
    page.evaluate("""() => {
        if (state.view.kind === 'project') projects.chatLive.c1 += 'More';
        else projects.live += 'More';
    }""")
    assert timeline.evaluate("s => s.scrollTop") == 0
    assert composer_geometry(page, root) == before


def check_pane_and_attachments(page):
    # Remount with a saved preference in this isolated browser context.
    pane = page.locator(".shell > .pane")
    handle = pane.get_by_role("separator", name="Resize side pane")

    def check_width(expected):
        page.wait_for_function("w => document.querySelector('.pane')?.offsetWidth === w", arg=expected)
        assert handle.get_attribute("aria-valuenow") == str(expected)
        assert page.locator(".centre").evaluate("e => e.clientWidth >= 400 && e.scrollWidth === e.clientWidth")
        composer_geometry(page, ".chat")

    def drag_to(width):
        box = handle.bounding_box()
        page.mouse.move(box["x"] + box["width"] / 2, box["y"] + 30)
        page.mouse.down()
        page.mouse.move(page.viewport_size["width"] - width, box["y"] + 30, steps=12)
        page.mouse.up()

    for saved in (720, 900):
        page.evaluate("state.rightOpen = false")
        pane.wait_for(state="detached")
        page.set_viewport_size({"width": 1024, "height": 600})
        page.evaluate("""width => {
            localStorage.setItem('council.rightWidth', width);
            state.rightOpen = true;
        }""", saved)
        check_width(384)
        check_menu(page, "left")
        page.set_viewport_size({"width": 1920, "height": 1080})
        check_width(saved)
        assert page.evaluate("Number(localStorage.getItem('council.rightWidth'))") == saved

    drag_to(280)
    check_width(280)
    drag_to(900)
    check_width(900)
    page.set_viewport_size({"width": 1024, "height": 600})
    check_width(384)
    drag_to(720)
    check_width(384)
    page.set_viewport_size({"width": 1920, "height": 1080})
    check_width(900)

    # Use the real file input and the dev mock's in-memory upload path.
    files = [{"name": f"test{i}.svg", "mimeType": "image/svg+xml",
              "buffer": b'<svg xmlns="http://www.w3.org/2000/svg" width="90" height="60"/>'}
             for i in range(32)]
    page.locator(".chat input[type=file]").set_input_files(files)
    page.wait_for_selector(".pending .thumb:nth-child(32)", state="attached", timeout=15000)
    for width, height in [(1920, 1080), (1024, 600), (900, 600), (390, 844), (320, 568)]:
        page.set_viewport_size({"width": width, "height": height})
        if width <= 760:
            page.wait_for_function("document.querySelector('.sidebar').getBoundingClientRect().right <= 0")
            assert not pane.count()
        composer_geometry(page, ".chat")
        assert page.locator(".chat .composer .primary").is_enabled()
        assert page.locator(".pending").evaluate("""strip =>
            strip.scrollWidth > strip.clientWidth && strip.scrollHeight <= strip.clientHeight + 1 &&
            strip.clientHeight < 100 && strip.scrollLeft === 0""")
        if width in (1024, 320):
            check_menu(page, "left")

    # Scroll only the strip, after the geometry assertions, and remove the final image.
    page.locator(".pending").evaluate("strip => strip.scrollLeft = strip.scrollWidth")
    last = page.get_by_role("button", name="Remove image").last
    assert last.evaluate("""button => {
        const r = button.getBoundingClientRect();
        return button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
    }""")
    last.click()
    assert page.locator(".pending .thumb").count() == 31
    composer_geometry(page, ".chat")
    page.evaluate("localStorage.removeItem('council.rightWidth')")


with sync_playwright() as playwright:
    browser = playwright.chromium.launch(executable_path=which("chromium"))
    page = browser.new_page()
    page.set_default_timeout(5000)
    page.goto("http://127.0.0.1:1420")
    page.wait_for_selector(".shell")
    page.evaluate("""async () => {
      window.state = (await import('/src/lib/state.svelte.ts')).app;
      window.projects = (await import('/src/lib/projects.svelte.ts')).projects;
      window.chat = (await import('/src/lib/chat.svelte.ts')).chat;
      window.updates = (await import('/src/lib/updates.svelte.ts')).updates;
      window.layout = (await import('/src/lib/remote.svelte.ts')).layout;
    }""")
    page.wait_for_function("projects.list.some(p => p.id === 'p1')")
    for view in ("project", "thread", "ask", "group"):
        if view in ("project", "thread"):
            page.evaluate("""kind => state.view = kind === 'project'
                ? {kind, id:'p1', section:'chat'} : {kind, id:'t1'}""", view)
            page.wait_for_selector(".centre .assistant")
            page.evaluate("""text => {
                const data = state.view.kind === 'project' ? projects.chat : projects.view;
                if (state.view.kind === 'project') window.decision = {...data.decisions[0]};
                else projects.openDecisions = [{...decision, thread_id:'t1'}];
                data.items.find(i => i.kind === 'assistant').text = text;
            }""", SAMPLE)
        else:
            page.evaluate("""([kind, text]) => {
                state.view = {kind:'ask'};
                chat.view = {chat:{kind, id:'fixture', title:'Layout'}, seats:[],
                    messages:[{id:'answer', label:'Claude', speaker:'seat', status:'done', exchange:1, text}]};
            }""", [view, SAMPLE])
        root = ".chat" if view == "project" else "." + view
        page.wait_for_selector(root + " .md table")
        for width, height, pane in [
            (1920, 1080, True), (1080, 650, True), (1024, 600, True),
            (960, 540, True), (1440, 900, False), (390, 844, False), (320, 568, False),
        ]:
            page.set_viewport_size({"width": width, "height": height})
            page.evaluate("pane => { layout.narrow = innerWidth <= 760; state.rightOpen = pane }", pane)
            page.evaluate("document.fonts.ready")
            if width <= 760:
                page.wait_for_function("document.querySelector('.sidebar').getBoundingClientRect().right <= 0")
            assert bool(page.locator(".shell > .pane").count()) == pane
            before = composer_geometry(page, root)
            if view == "project" and width in (320, 1024, 1080):
                check_menu(page, "left" if width != 1080 else "right")
                assert composer_geometry(page, root) == before
            result = page.locator(root).evaluate("""el => {
                const scroll = el.querySelector('.scroll');
                const md = scroll.querySelector('table').closest('.md');
                const code = md.querySelector('pre');
                const table = md.querySelector('table');
                return {
                    height: scroll.clientHeight, pane: scroll.clientWidth, code: code.clientWidth, table: table.clientWidth,
                    prose: md.querySelector('p').clientWidth,
                    overflow: [document.documentElement, el.parentElement, el, scroll, md]
                        .map(node => node.scrollWidth - node.clientWidth),
                    tool: el.querySelector('.run')?.offsetWidth,
                };
            }""")
            print(f"{view} {width}x{height} code={result['code']} transcript={result['height']}")
            assert max(result["overflow"]) <= 1
            assert result["height"] >= 70
            assert result["pane"] - 45 <= result["code"] == result["table"] <= result["pane"]
            if view in ("project", "thread"):
                assert result["tool"] == result["pane"]
            if width >= 1440:
                assert result["code"] > 1000 and result["prose"] < 900

        if view in ("project", "thread"):
            assert page.locator(".centre .banner").count()
            assert page.locator(root + " .decision.open").count()
            check_stream(page, root)
            # Keep the live reply and pending decision mounted across desktop resizes.
            page.set_viewport_size({"width": 1920, "height": 1080})
            page.evaluate("() => { layout.narrow = false; state.rightOpen = true }")
            for width, height in [(1920, 1080), (1024, 600), (1440, 900)]:
                page.set_viewport_size({"width": width, "height": height})
                before = composer_geometry(page, root)
                page.evaluate("""() => {
                    if (state.view.kind === 'project') projects.chatLive.c1 += ' Still streaming.';
                    else projects.live += ' Still streaming.';
                }""")
                assert composer_geometry(page, root) == before
            handle = page.get_by_role("separator", name="Resize side pane")
            initial = composer_geometry(page, root)
            for key, delta in [("ArrowLeft", 20), ("ArrowRight", 0)]:
                handle.press(key)
                resized = composer_geometry(page, root)
                assert resized["width"] == initial["width"] - delta
                assert resized["bottom"] == initial["bottom"]
            page.evaluate("updates.dismissed = updates.status.ready || updates.status.available.version")
            page.wait_for_selector(".centre .banner", state="hidden")
            composer_geometry(page, root)
            page.evaluate("updates.dismissed = null")

        if view == "project":
            check_pane_and_attachments(page)

        if view == "ask":
            page.evaluate("""() => {
                const messages = chat.view.messages;
                messages.push({...messages[0], id:'second'});
            }""")
            page.wait_for_selector(".panels .reply:nth-child(2)")
            for width in (390, 1920):
                page.set_viewport_size({"width": width, "height": 900})
                page.evaluate("layout.narrow = innerWidth <= 760")
                assert page.locator(".panels").evaluate("""grid => {
                    const [a, b] = grid.querySelectorAll('.reply');
                    return Math.abs(a.clientWidth - b.clientWidth) <= 1 &&
                        grid.parentElement.scrollWidth === grid.parentElement.clientWidth &&
                        (innerWidth < 760 ? grid.scrollWidth > grid.clientWidth :
                            grid.scrollWidth === grid.clientWidth && a.clientWidth > 700);
                }""")
    browser.close()

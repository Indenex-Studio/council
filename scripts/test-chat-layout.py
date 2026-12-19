"""Run with Python Playwright and Chromium against npm run dev (mock data only)."""
from shutil import which

from playwright.sync_api import sync_playwright

SAMPLE = ("Readable prose. " * 80 + "\n\n~~~\n" + "x" * 500 + "\n~~~\n\n"
          + "|Column" * 18 + "|\n" + "|---" * 18 + "|\n" + "|long_identifier" * 18 + "|")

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
        for width, height, pane in [(1920, 1080, True), (1440, 900, False), (390, 844, False)]:
            page.set_viewport_size({"width": width, "height": height})
            page.evaluate("pane => { layout.narrow = innerWidth <= 760; state.rightOpen = pane }", pane)
            page.evaluate("document.fonts.ready")
            # A project with banners and pending decisions may need vertical scrolling.
            page.locator(root + " :is(.composer, .controls)").scroll_into_view_if_needed()
            result = page.locator(root).evaluate("""el => {
                const scroll = el.querySelector('.scroll');
                const md = scroll.querySelector('table').closest('.md');
                const code = md.querySelector('pre');
                const table = md.querySelector('table');
                const input = el.querySelector('.composer, .controls').getBoundingClientRect();
                return {
                    height: scroll.clientHeight, pane: scroll.clientWidth, code: code.clientWidth, table: table.clientWidth,
                    prose: md.querySelector('p').clientWidth,
                    overflow: [document.documentElement, el.parentElement, el, scroll, md]
                        .map(node => node.scrollWidth - node.clientWidth),
                    composer: input.top >= el.getBoundingClientRect().top - 1 && input.bottom <= innerHeight + 1,
                    tool: el.querySelector('.run')?.offsetWidth,
                };
            }""")
            print(view, width, result)
            assert max(result["overflow"]) <= 1
            assert result["composer"] and result["height"] >= 100
            assert result["pane"] - 45 <= result["code"] == result["table"] <= result["pane"]
            if view in ("project", "thread"):
                assert result["tool"] == result["pane"]
            if width >= 1440:
                assert result["code"] > 1000 and result["prose"] < 900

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

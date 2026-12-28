# Search jumps in real Chromium

`python3 scripts/search-jump/check.py` opens the whole app (with the dev mock, no backend) at 320, 390,
1100 and 1440 px, with and without the update banner. It searches the project chat and jumps to a worker
notice, and to a message of yours and a coordinator's reply, each both already loaded and in older history. It
checks whose message each one is. In every frame, only the conversation may scroll:
the shell stays at the top and the header and composer don't move.

Needs `npm ci`, Python Playwright and `chromium` on the `PATH`.

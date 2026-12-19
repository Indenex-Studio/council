# Managed Firefox reads

Use a trusted local stdio MCP server in Shared tools. Council reserves the names
`firefox`, `claude-in-firefox`, `firefox-bridge` and `firefox-mcp` (case insensitive,
underscores also accepted). Enable one for the project and include the site in
Allowed websites. Use an absolute executable path. For Node or Python, pass
the installed script's absolute path as the first argument. Keep the installation
outside worker-writable directories. The process runs from `/` with only HOME
and a fixed PATH. Environment overrides, HTTP servers and shell wrappers are
unsupported. Arguments appear in the decision card, so keep secrets out of them.

Council removes these servers from shared CLI launches. Codex disables matching
servers discovered in its configuration. Claude runs with strict MCP configuration
when a reserved server is configured, which also disables account connectors.
A server configured under another name remains a regular shared tool.

## Worker interface

Only a local worker can request a read. The first call opens a Council decision.
For example, call `firefox_read` with

```json
{"tab_id":74,"domain":"app.example.org","operation":"get_text"}
```

The same approval covers `read_page` for that exact tab and HTTPS host. Council
rejects extra arguments. No arbitrary RPC, text input, navigation, JavaScript
or tab creation is exposed. Call `firefox_revoke` with `{}` to end the grant.
Changing scope drops the previous grant. Repeat the new request for approval.

## Bridge contract and policy hooks

The bridge must support newline-delimited JSON-RPC, MCP initialization and a
single-page `tools/list` including all three tools. Council calls
`tabs_context_mcp` with `{"createIfEmpty":false}` and expects
`{"tabs":[{"id":74,"url":"https://app.example.org/"}]}` in structuredContent
or JSON text. It also accepts tabId in place of id. Reads take `{"tabId":74}`
and must return text content. Unexpected frames, catalog changes, missing tab
metadata and non-text reads fail closed.

Council checks the browser-reported URL before and after each read and discards
results on a mismatch. These snapshots cannot detect a navigation away and back
between checks. Use a trusted bridge that binds reads to the intended document
when concurrent navigation is possible.

The authenticated MCP route owns one slot per token. Extend
`mcp::managed::Policy::resolve` for additional policy inputs. Policy writers call
`Grants::revoke_managed(Some(project_id))` or `revoke_managed(None)` for global
changes. Interrupt uses `revoke_managed_thread`. Stop and worker exit use
`revoke_thread`, which also closes the token. Grants expire after 15 minutes
and never survive a process restart. No decision authorizes terminal writes.

Run `cargo test --lib managed` and `cargo test --lib t74` from src-tauri.
The fixture uses Python 3 and an in-memory database without a live browser.

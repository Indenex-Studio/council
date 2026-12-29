<script lang="ts">
  import { ask } from "./ask";
  import { autoClear } from "./flash.svelte";
  import { onMount } from "svelte";
  import { api, onEvent, type RemoteStatus } from "./api.svelte";

  let st = $state<RemoteStatus | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let busy = $state(false);
  let port = $state(47613);
  let host = $state("");
  let hostSaved = $state(false);
  let pairing = $state<{ url: string; qr_svg: string; until: number } | null>(null);
  let now = $state(Date.now());
  let copied = $state(false);

  async function load() {
    try {
      st = await api.remoteStatus();
      port = st.port;
      host = st.public_host;
    } catch (e) {
      err = String(e);
    }
  }

  onMount(() => {
    void load();
    const t = setInterval(() => (now = Date.now()), 1000);
    let off: (() => void) | undefined;
    void onEvent("remote-changed", () => {
      pairing = null;
      void load();
    }).then((f) => (off = f));
    return () => {
      clearInterval(t);
      off?.();
    };
  });

  async function toggle(on: boolean) {
    busy = true;
    err = null;
    try {
      await api.remoteSet(on, port, host);
      if (!on) pairing = null;
      // The server starts in the background.
      await new Promise((r) => setTimeout(r, 400));
      await load();
    } catch (e) {
      err = String(e);
    } finally {
      busy = false;
    }
  }

  async function saveHost() {
    err = null;
    try {
      await api.remoteSet(st!.enabled, port, host);
      hostSaved = true;
      setTimeout(() => (hostSaved = false), 1500);
      await load();
    } catch (e) {
      err = String(e);
    }
  }

  async function pair(via: "tailscale" | "cloudflare") {
    err = null;
    try {
      const p = await api.remotePair(via);
      pairing = { url: p.url, qr_svg: p.qr_svg, until: Date.now() + p.expires_in_secs * 1000 };
    } catch (e) {
      err = String(e);
    }
  }

  async function revoke(id: string, name: string) {
    if (!await ask(`Remove ${name}?`, { ok: "Remove", detail: "It can't open Council any more until you pair it again.", danger: true })) return;
    try {
      await api.remoteRevoke(id);
      await load();
    } catch (e) {
      err = String(e);
    }
  }

  async function copy(text: string) {
    await navigator.clipboard.writeText(text);
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }

  const left = $derived(pairing ? Math.max(0, Math.round((pairing.until - now) / 1000)) : 0);
  $effect(() => {
    if (pairing && left === 0) pairing = null;
  });
  const ago = (t: number) => {
    const m = Math.round((Date.now() - t) / 60000);
    return m < 2 ? "just now" : m < 120 ? `${m} min ago` : m < 2880 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} days ago`;
  };
</script>

<h2>Council Remote</h2>
<p class="small muted">Use Council from your phone or laptop. Council listens only on this computer; you carry it to your devices with Tailscale (devices that can run its VPN) and/or a Cloudflare tunnel behind Cloudflare Access (a browser is enough). Each device must also be paired here. Workers keep running on this computer (or in the cloud) either way.</p>
{#if st}
  <div class="grid">
    <span>Council Remote</span>
    <div class="row wrap">
      <label class="check"><input type="checkbox" checked={st.enabled} disabled={busy} onchange={(e) => toggle((e.currentTarget as HTMLInputElement).checked)} /> On</label>
      <label class="small row">Port <input class="port" type="number" min="1024" max="65535" bind:value={port} disabled={busy || st.enabled} /></label>
      {#if st.enabled}<span class="small" class:ok-text={st.listening}>{st.listening ? `Listening on 127.0.0.1:${st.port}` : (st.error ?? "Starting…")}</span>{/if}
    </div>

    <span>Tailscale</span>
    <div class="small">
      {#if !st.tailscale.installed}
        Tailscale isn't installed on this computer. Install it from tailscale.com (on Bazzite: <code>ujust</code> or <code>rpm-ostree install tailscale</code>), then sign in.
      {:else if !st.tailscale.running}
        Tailscale is installed but {st.tailscale.state === "NeedsLogin" ? "not signed in" : "not running"}. Start it and sign in yourself (Council never signs in for you):
        <div class="cmd"><code>sudo systemctl enable --now tailscaled</code></div>
        <div class="cmd"><code>sudo tailscale up</code></div>
        Then install Tailscale on your phone and laptop and sign in with the same account.
      {:else}
        <span class="ok-text">Connected</span> as <code>{st.tailscale.dns_name}</code>
      {/if}
    </div>

    {#if st.enabled && st.tailscale.running}
      <span>Share with your tailnet</span>
      <div class="small">
        {#if st.tailscale.served}
          <span class="ok-text">Shared</span> at <code>{st.url}</code> (only your tailnet can reach it).
        {:else}
          Run this once on this computer (it lasts across restarts). If Tailscale asks you to turn on HTTPS certificates for your tailnet, follow its link.
          <div class="cmd row"><code class="grow">{st.serve_command}</code><button class="ghost small" onclick={() => copy(st!.serve_command)}>{copied ? "Copied" : "Copy"}</button></div>
          <button class="ghost small" onclick={load}>Check again</button>
        {/if}
      </div>
    {/if}

    <span>Cloudflare tunnel</span>
    <div class="small">
      <div class="row cmd"><input class="grow" placeholder="council.example.com" bind:value={host} /><button class="ghost small" onclick={saveHost}>{hostSaved ? "Saved" : "Save"}</button></div>
      {#if st.public_host}
        {#if st.cloudflared.running}<span class="ok-text">cloudflared is running on this computer.</span>{:else}<span>cloudflared isn't running on this computer yet.</span>{/if}
        Council only answers requests from <code>{st.public_host}</code> that passed Cloudflare Access, and the device must still be paired here.
      {/if}
      <details>
        <summary>How to set it up (in your Cloudflare dashboard, about 10 minutes)</summary>
        <ol>
          <li><b>Access first</b>, so the address is never open: Zero Trust → Access → Applications → Add an application → Self-hosted. Application domain: the hostname above. Add a policy: Action <i>Allow</i>, Include <i>Emails</i> = your own email. Login method: One-time PIN (or Google).</li>
          <li>Zero Trust → Networks → Tunnels → Create a tunnel → Cloudflared. Name it after this computer.</li>
          <li>Install the connector on this computer. On Bazzite: <code>brew install cloudflared</code>, then run the <code>sudo cloudflared service install &lt;token&gt;</code> command the dashboard shows, with the full path: <code>sudo /home/linuxbrew/.linuxbrew/bin/cloudflared service install &lt;token&gt;</code>.</li>
          <li>Public hostname: the same hostname; Service type <i>HTTP</i>, URL <code>localhost:{st.port}</code>.</li>
          <li>Back here: Save the hostname, then <b>Pair a device</b> → via Cloudflare, and scan the code with your phone. Cloudflare asks for your email PIN once, then Council pairs.</li>
        </ol>
      </details>
    </div>

    {#if st.enabled && st.listening}
      <span>Devices</span>
      <div>
        {#each st.devices as d (d.id)}
          <div class="row small dev"><span class="grow">{d.name}</span><span class="muted">used {ago(d.last_seen)}</span><button class="ghost small" onclick={() => revoke(d.id, d.name)}>Remove</button></div>
        {:else}
          <p class="small muted">No devices yet.</p>
        {/each}
        {#if pairing}
          <div class="pair">
            <div class="qr">{@html pairing.qr_svg}</div>
            <div class="small">
              <p>Scan this with the device's camera, or open the link on it. The link works once, for {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")} more.</p>
              {#if pairing.url.startsWith("http://127.0.0.1")}<p class="muted">Tailscale isn't sharing Council yet, so this link only works on this computer.</p>{/if}
              <div class="row"><code class="grow ell">{pairing.url.replace(/#.*/, "#…")}</code><button class="ghost small" onclick={() => copy(pairing!.url)}>Copy link</button></div>
              <button class="ghost small" onclick={() => (pairing = null)}>Cancel</button>
            </div>
          </div>
        {:else}
          <div class="row wrap">
            {#if st.public_host}<button onclick={() => pair("cloudflare")}>Pair a device via Cloudflare</button>{/if}
            <button onclick={() => pair("tailscale")}>Pair a device{st.public_host ? " via Tailscale" : ""}</button>
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/if}
{#if err}<div class="error-box small">{err}</div>{/if}

<style>
  .grid { display: grid; grid-template-columns: 210px 1fr; gap: 10px 16px; align-items: start; }
  .grid > span { padding-top: 6px; }
  .check { display: flex; gap: 8px; align-items: center; }
  .port { width: 90px; }
  .wrap { flex-wrap: wrap; gap: 12px; }
  .cmd { margin: 6px 0; gap: 8px; }
  details { margin-top: 6px; }
  ol { padding-left: 18px; line-height: 1.5; }
  .dev { padding: 4px 0; gap: 12px; }
  .pair { display: flex; gap: 16px; align-items: flex-start; margin-top: 8px; flex-wrap: wrap; }
  .qr { width: 240px; height: 240px; background: #fff; padding: 8px; border-radius: 8px; flex: none; }
  .qr :global(svg) { width: 100%; height: 100%; }
  .ok-text { color: var(--ok); }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @media (max-width: 760px) { .grid { grid-template-columns: 1fr; } }
</style>

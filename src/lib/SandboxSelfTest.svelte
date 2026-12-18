<script lang="ts">
  // Only mounted when the app was started with COUNCIL_SELFTEST=sandbox. Loads the probe page in the
  // same sandboxed iframe the preview uses and hands its report to Rust, which judges it and exits.
  import { onMount } from "svelte";
  import { api } from "./api.svelte";

  // The control run loosens the iframe on purpose (same origin) to prove the probe notices.
  let { control = false }: { control?: boolean } = $props();

  let url = $state<string | null>(null);
  let mermaidUrl = $state<string | null>(null);
  let status = $state("Starting sandbox self-test…");

  onMount(() => {
    const startHref = location.href;
    let done = false;
    let results: Record<string, string> | null = null;
    let mermaid: string | null = null;
    const finish = (force = false) => {
      if (done || (!force && (results === null || mermaid === null))) return;
      done = true;
      status = "Reporting…";
      void api.selftestReport({ results: results ?? { probe_reported: "OPEN: no report within 30 s" }, top_still_app: location.href === startHref, mermaid: mermaid ?? "no report within 30 s" });
    };
    window.addEventListener("message", (e) => {
      // Sandboxed frames have an opaque origin ("null"); accept only our probes' shapes.
      if (e.data && e.data.councilSelftest === true && typeof e.data.results === "object") results = e.data.results;
      else if (e.data && typeof e.data.councilMermaid === "string") mermaid = e.data.councilMermaid;
      finish();
    });
    setTimeout(() => finish(true), 30_000);
    void (async () => {
      url = await api.artifactPreviewUrl(await api.selftestArtifact("html"), 1);
      mermaidUrl = await api.artifactPreviewUrl(await api.selftestArtifact("mermaid"), 1);
      status = "Probes running…";
    })();
  });
</script>

<div class="st">
  <strong>{status}</strong>
  {#if url}
    {#if control}<iframe title="Sandbox probe" src={url} sandbox="allow-scripts allow-same-origin allow-popups allow-forms"></iframe>
    {:else}<iframe title="Sandbox probe" src={url} sandbox="allow-scripts"></iframe>{/if}
  {/if}
  {#if mermaidUrl}<iframe title="Mermaid probe" src={mermaidUrl} sandbox="allow-scripts"></iframe>{/if}
</div>

<style>
  .st { position: fixed; right: 12px; bottom: 12px; z-index: 100; background: var(--surface); border: 2px solid var(--accent); border-radius: 8px; padding: 8px; width: 320px; }
  iframe { width: 100%; height: 80px; border: 1px solid var(--border); }
</style>

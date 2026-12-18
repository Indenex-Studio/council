<script lang="ts">
  // Copy a message's text (Markdown as written) to the clipboard.
  let { text, label = "Copy" }: { text: string; label?: string } = $props();
  let done = $state(false);
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // Older webviews: copy through a hidden text area.
      const t = document.createElement("textarea");
      t.value = text;
      document.body.appendChild(t);
      t.select();
      document.execCommand("copy");
      t.remove();
    }
    done = true;
    setTimeout(() => (done = false), 1200);
  }
</script>

<button type="button" class="ghost tiny copy" onclick={copy} title="Copy the message" aria-label="Copy the message">{done ? "Copied" : label}</button>

<style>
  .copy { font-size: 11.5px; padding: 0 6px; }
</style>

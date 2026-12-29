<script lang="ts">
  // For codeView.mounted.test.ts: one CodeView whose code changes, as when switching artifact versions.
  import { untrack } from "svelte";
  import CodeView from "./CodeView.svelte";
  type Shown = { code: string; lang: string | null };
  let props: Shown = $props();
  let shown = $state.raw<Shown>(untrack(() => ({ code: props.code, lang: props.lang })));
  export function show(next: Shown) {
    shown = next;
  }
</script>

<CodeView code={shown.code} lang={shown.lang} />

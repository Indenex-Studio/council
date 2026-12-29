<script lang="ts">
  // Signs in to a new account, or again to one that Settings lists. The provider's own program does the
  // sign-in in the browser; this shows where it stands. Nothing here asks for a password or code.
  import { onMount, tick } from "svelte";
  import { isRemote, type BackendKind } from "./api.svelte";
  import type { Left, Outcome, SaveFailure, SignInTarget, StartFailure, UnconfirmedReason } from "./accountSignin/model";
  import { signIn } from "./accountSignin/session.svelte";
  import { app } from "./state.svelte";
  import BackendMark from "./BackendMark.svelte";
  import CopyButton from "./CopyButton.svelte";

  /** Gives the keyboard back to where signing in to this account again started. */
  let { back }: { back?: (accountId: string) => void } = $props();
  const s = $derived(signIn.state);
  let name = $state("");
  let panel = $state<HTMLElement | null>(null);

  onMount(() => {
    signIn.opened();
    return () => signIn.left();
  });

  const brand = (k: BackendKind) => (k === "claude" ? "Claude" : "ChatGPT");
  const program = (k: BackendKind) => (k === "claude" ? "Claude Code" : "Codex");

  // A name to start from, not taken yet.
  function suggest(kind: BackendKind): string {
    const taken = new Set(app.accounts.map((a) => a.name.toLowerCase()));
    let n = 1;
    while (taken.has((n === 1 ? brand(kind) : `${brand(kind)} ${n}`).toLowerCase())) n++;
    return n === 1 ? brand(kind) : `${brand(kind)} ${n}`;
  }
  // Each step replaces the last one, so the keyboard follows it.
  let shown = "choosing";
  let account: string | null = null;
  $effect(() => {
    const step = s.phase === "choosing" && s.target?.mode === "reconnect" ? `confirm ${s.target.accountId}` : s.phase;
    if (step === shown) return;
    const from = shown;
    shown = step;
    if (s.phase === "review" && from !== "saving") name = suggest(s.attempt.target.kind);
    const target = s.phase === "choosing" ? s.target : s.attempt.target;
    if (step === "choosing") {
      // The button that was pressed is gone. Leave the keyboard alone if it is elsewhere by now.
      const last = account;
      void tick().then(() => {
        if (document.activeElement !== document.body) return;
        if (last) back?.(last);
        if (document.activeElement === document.body) panel?.focus({ preventScroll: true });
      });
    }
    account = target?.mode === "reconnect" ? target.accountId : null;
    if (step !== "choosing") void tick().then(() => { panel?.focus(); panel?.scrollIntoView?.({ block: "nearest" }); });
  });

  const START: Record<StartFailure, (k: BackendKind) => string> = {
    cli_missing: (k) => `${program(k)} isn't installed, or Council can't find it. Install it, or set its path in Settings.`,
    cli_outdated: () => "This version of Claude Code can lose a sign-in. Update it, then try again.",
    port_busy: () => "Another program is using the port Codex needs, perhaps another Codex sign-in. Finish or close it, then try again.",
    workers_running: () => "Workers or replies are using this account. Stop them or let them finish, then try again.",
    shared_profile: () => "This account shares its folder or sign-in file with another one, so signing in here would change both. Add a new account instead.",
    profile_unclear: (k) => `Council can't tell which sign-in ${program(k)} uses in this folder, so it changed nothing. An API key or a setting may be in charge there. Add a new account instead.`,
    busy: () => "The earlier sign-in is still closing. Try again in a moment.",
    could_not_start: (k) => `${program(k)} didn't start.`,
  };
  const CHECK: Record<UnconfirmedReason, string> = {
    unchanged: "Council can't see a new sign-in yet. The earlier one may still be showing.",
    not_finished: "The program reported a problem, so Council didn't accept this sign-in.",
    not_subscription: "This is signed in with an API key or another method, not with your subscription.",
    not_signed_in: "This account isn't signed in.",
    could_not_check: "Council couldn't tell whether the sign-in worked.",
  };
  const SAVE: Record<SaveFailure, string> = {
    already_added: "This account is already in Council.",
    name_taken: "Another account has that name. Choose a different one.",
    could_not_save: "Council couldn't add the account. Check the name (48 characters at most) and try again.",
  };
  // What the account holds after a sign-in that was stopped.
  function now(l: Left, t: SignInTarget): string {
    const who = t.mode === "reconnect" ? t.name : "The account";
    switch (l.state) {
      case "changed": return `But the browser had already finished: ${who} is now signed in as ${l.email}, not ${l.previous_email}.`;
      case "kept": return `${who} is still signed in to the same account.`;
      case "signed_out": return `${who} is signed out now, so sign in again before you use it.`;
      case "stored": return `But the browser had already finished, so that sign-in stays in ${l.folder}. Council doesn’t use it.`;
    }
  }
  // Codex accounts already here. Codex doesn't say whether a new one is the same.
  const others = $derived(app.accounts.filter((x) => x.kind === "codex" && !(s.phase !== "choosing" && s.attempt.target.mode === "reconnect" && s.attempt.target.accountId === x.id)).map((x) => x.name));
  function ended(o: Outcome, t: SignInTarget): { title: string; text: string } {
    const again = t.mode === "reconnect" ? ` If ${t.name} was signed in before, it may need signing in again.` : "";
    switch (o.kind) {
      case "cancelled": return { title: "Sign-in cancelled", text: `You can close the browser tab. ${o.left ? now(o.left, t) : again}` };
      case "timed_out": return { title: "Sign-in timed out", text: `It wasn’t finished within 10 minutes. ${o.left ? now(o.left, t) : again}` };
      case "failed": return { title: "Sign-in didn't start", text: START[o.reason](t.kind) };
      case "unconfirmed": return { title: "Sign-in not confirmed", text: `${CHECK[o.reason]}${o.reason === "not_signed_in" ? "" : again}` };
    }
  }
</script>

{#if !isRemote}
  <section class="card signin" bind:this={panel} tabindex="-1" aria-label="Account sign-in">
    {#if s.phase === "choosing"}
      {@const l = s.leftover}
      {#if s.target?.mode === "reconnect"}
        {@const t = s.target}
        <strong>Sign in to {t.name} again?</strong>
        <p class="small muted">
          This replaces the sign-in saved for {t.name}, also for your own terminal.
          {#if t.kind === "codex"}Codex gives up the current one as soon as you continue, even if you cancel.{:else}You may lose the current one even if you cancel.{/if}
          For a different {brand(t.kind)} account, add a new one instead.
        </p>
        <div class="row wrap">
          <button class="primary" onclick={() => signIn.send({ type: "start_requested" })} disabled={!!l}>Sign in again</button>
          <button onclick={() => { signIn.left(); signIn.opened(); }}>Keep the current one</button>
        </div>
      {:else}
        <strong>Add an account</strong>
        <p class="small muted">Sign in on the provider’s site in your browser. Each account gets its own folder, so the ones you have stay as they are.</p>
        <div class="row wrap">
          {#each ["claude", "codex"] as const as kind (kind)}
            <button class="provider" onclick={() => signIn.add(kind)} disabled={!!l}><BackendMark {kind} size={18} /> Continue with {brand(kind)}</button>
          {/each}
        </div>
      {/if}
      {#if l?.waitingFor === "stop"}
        <p class="small muted" role="status">
          {#if l.stopUnconfirmed}The earlier sign-in couldn’t be closed. <button class="ghost" onclick={() => signIn.send({ type: "cancel_requested", attemptId: l.attemptId })}>Try to close it again</button>
          {:else}Closing the earlier sign-in…{/if}
        </p>
      {/if}
    {:else}
      {@const a = s.attempt}
      {@const kind = a.target.kind}
      {@const cancel = () => signIn.send({ type: "cancel_requested", attemptId: a.id })}
      {@const close = () => signIn.send({ type: "dismissed", attemptId: a.id })}
      {#if s.phase === "starting" || s.phase === "waiting_for_browser" || s.phase === "checking"}
        <div class="row wrap" role="status">
          <span class="dot work"></span>
          <strong class="grow">{s.phase === "starting" ? `Opening ${brand(kind)}…` : s.phase === "checking" ? "Checking the sign-in…" : "Continue in your browser"}</strong>
          <button onclick={cancel}>Cancel sign-in</button>
        </div>
        {#if s.phase === "waiting_for_browser"}
          <p class="small muted">Sign in on {brand(kind)}’s page, then come back here. Leaving Accounts cancels the sign-in.</p>
          <div class="row wrap">
            <button class="ghost" onclick={() => signIn.terminal(a.id, false)}>No page opened</button>
            <button class="ghost" onclick={() => signIn.terminal(a.id, true)}>The page couldn’t connect back</button>
          </div>
        {/if}
      {:else if s.phase === "terminal"}
        <strong>Finish in a terminal</strong>
        {#if s.command}
          <p class="small muted">
            Run this command in a terminal on this computer and open the address it shows.
            {#if kind === "claude"}If the page gives you a code, paste it into the terminal, not here.{:else if s.command.endsWith("--device-auth")}Enter the code it shows on that page. Device codes must be turned on in ChatGPT’s security settings.{/if}
          </p>
          <div class="command"><code>{s.command}</code><CopyButton text={s.command} /></div>
          {@const again = s.note === "unchanged" && kind === "codex" && a.target.mode === "reconnect" ? a.target.accountId : null}
          {#if s.note}<div class="error-box small" role="alert">{again ? "Codex can’t show whether this sign-in is new. If the terminal said it worked, close this and send a test prompt." : CHECK[s.note]}</div>{/if}
          <div class="row wrap">
            <button class="primary" onclick={() => signIn.send({ type: "terminal_check_requested", attemptId: a.id })} disabled={s.checking}>{s.checking ? "Checking…" : "I’ve finished"}</button>
            {#if again}<button onclick={() => signIn.testInstead(a.id, again)} disabled={s.checking}>Close and send a test prompt</button>{/if}
            <button onclick={cancel}>Cancel sign-in</button>
          </div>
        {:else}
          <p class="small muted" role="status">Closing the browser sign-in first…</p>
        {/if}
      {:else if s.phase === "stopping"}
        <div class="row wrap" role="status">
          <span class="dot work"></span>
          <strong class="grow">{s.stopUnconfirmed ? "The sign-in couldn’t be closed" : "Closing the sign-in…"}</strong>
          {#if s.stopUnconfirmed}<button onclick={cancel}>Try again</button>{/if}
        </div>
      {:else if s.phase === "ended"}
        {@const e = ended(s.outcome, a.target)}
        <div role="alert"><strong>{e.title}</strong><p class="small muted">{e.text}</p></div>
        <div class="row wrap">
          <button class="primary" onclick={() => signIn.send({ type: "retry_requested", attemptId: a.id })}>Try again</button>
          <button onclick={close}>Close</button>
        </div>
      {:else if s.phase === "review" || s.phase === "saving"}
        {@const { email, previousEmail, environment, sameAs, folder } = s.account}
        {@const isNew = a.target.mode === "new"}
        <strong>{email ? `Signed in as ${email}` : `Signed in to ${brand(kind)}`}</strong>
        {#if !isNew && email && previousEmail && email !== previousEmail}
          <div class="error-box small" role="alert">{a.target.mode === "reconnect" ? a.target.name : ""} was signed in as {previousEmail} before. It now uses {email}.</div>
        {:else if !email}
          <p class="small muted">{program(kind)} doesn’t say which account this is, so name it for the one you just used.{#if others.length} If your browser was already signed in, it may be the same as {others.join(" or ")}.{/if}</p>
        {/if}
        {#if sameAs}
          <div class="error-box small" role="alert">{isNew ? "This is" : "That is also"} the account that {sameAs} uses. Two of the same share one limit, and a second review from it isn’t a second opinion.</div>
        {/if}
        {#if environment.length}
          <div class="error-box small">Council was started with {environment.join(", ")} set. Workers may use that instead of this account.</div>
        {/if}
        <form class="row wrap" onsubmit={(ev) => { ev.preventDefault(); signIn.send({ type: "save_requested", attemptId: a.id, name }); }}>
          {#if isNew}<input type="text" class="grow" bind:value={name} maxlength="48" aria-label="Account name" disabled={s.phase === "saving"} />{/if}
          <button type="submit" class="primary" disabled={s.phase === "saving" || (isNew && !name.trim())}>{s.phase === "saving" ? "Saving…" : isNew ? (sameAs ? "Add anyway" : "Add account") : "Done"}</button>
          {#if isNew}<button type="button" onclick={close} disabled={s.phase === "saving"}>Don’t add it</button>{/if}
        </form>
        {#if isNew && folder}<p class="small muted">If you don’t add it, the sign-in stays in {folder}, and Council doesn’t use it.</p>{/if}
        {#if s.phase === "review" && s.saveError}<div class="error-box small" role="alert">{SAVE[s.saveError]}</div>{/if}
      {:else if s.phase === "saved"}
        <div class="row wrap" role="status">
          <span class="dot ok"></span>
          <strong class="grow">{a.target.mode === "new" ? "Account added" : `${a.target.name} is signed in`}</strong>
          <button onclick={close}>Close</button>
        </div>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .signin { display: flex; flex-direction: column; gap: 10px; margin-top: 12px; }
  .signin:focus { outline: none; }
  .signin p { margin: 0; }
  .signin :is([role="alert"]) p { margin-top: 4px; }
  /* On a phone the buttons go below the name. */
  .signin input { flex: 1 1 200px; min-width: 0; }
  .provider { display: inline-flex; align-items: center; gap: 8px; }
  .command { display: flex; align-items: flex-start; gap: 8px; }
  .command code { flex: 1; min-width: 0; overflow-wrap: anywhere; user-select: all; max-height: 9em; overflow-y: auto; }
  @media (max-width: 480px) { .provider { width: 100%; justify-content: center; } }
</style>

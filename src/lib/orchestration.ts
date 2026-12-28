import { invoke } from "@tauri-apps/api/core";
import type { api, BackendKind } from "./api.svelte";

// Native only. There is no Remote endpoint or browser simulation for routing.
export const nativeRouting = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
export type Provider = BackendKind;
export const profiles = ["balanced", "quality", "performance", "conservation", "custom"] as const;
export type Scope =
  | { scope: "global" }
  | { scope: "provider"; provider: Provider }
  | { scope: "project"; project_id: string; provider?: Provider }
  | { scope: "agent"; thread_id: string; project_id?: string; provider?: Provider };

export interface Policy {
  profile?: string;
  provider?: Provider;
  model?: string;
  effort?: string;
  speed?: string;
  pinned?: boolean;
  preferred?: string[];
  fallbacks?: string[];
  denied?: string[];
  allowed?: string[];
  account_id?: string;
  provider_caps?: Partial<Record<Provider, number>>;
  // Optional extensions, sent only when get advertises these fields.
  role_defaults?: Partial<Record<"coordinator" | "worker" | "reviewer", { model?: string; effort?: string }>>;
  cross_provider_review?: "off" | "prefer" | "require";
  review_providers?: Provider[];
  max_parallel?: number;
  max_retries?: number;
}

export interface Model {
  provider: Provider;
  account_id: string;
  id: string;
  available: boolean;
  efforts: string[];
  speeds: string[];
  capabilities?: string[];
  capability_sources?: Record<string, string>;
  effort_source?: string;
  context_window?: number | null;
  context_source?: string;
  evidence_ref?: string;
  source?: string;
  transport?: "local" | "cloud";
  billing_source?: string;
  generation_source?: string;
  can_confirm?: boolean;
  superseded?: boolean;
  expires_at_ms?: number;
  // Optional eligibility evidence supplied by the T192 registry.
  verified?: boolean;
  account_available?: boolean;
  subscription_included?: boolean;
  billing?: string;
  paid?: boolean;
  requires_credits?: boolean;
  extra_usage?: boolean;
  requires_extra_usage?: boolean;
  fable?: boolean;
  legacy?: boolean;
  current?: boolean;
  auto?: boolean;
}

export interface Usage {
  provider: Provider;
  account_id: string;
  basis?: "session_total" | "turn";
  remaining_pct?: number | null;
  weekly_remaining_pct?: number | null;
  reset_at_ms?: number | null;
  weekly_reset_at_ms?: number | null;
  observed_at_ms?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
}

// Optional get/set extension: T194 bench::report's result, never raw runs.
export interface BenchmarkRow {
  config: string;
  phase: string;
  injection: string;
  verified: number;
  failed: number;
  abandoned: number;
  verified_ms: number | "unknown";
}

export interface Agent {
  provider: Provider;
  account_id: string | null;
  thread_id: string;
  generation?: number | null;
  requested_model: string | null;
  confirmed_model: string | null;
  confirmed_effort?: string | null;
  effort: string | null;
  speed: string | null;
  reason: string | null;
}

// Shared by project threads and Ask/group seats. A seat ID is a thread_id
// in the native orchestration API, even before a CLI session is confirmed.
export interface RoutingTarget {
  id: string;
  backend: Provider;
  account_id: string | null;
  generation?: number;
  label?: string;
  kind?: string;
  model?: string | null;
}

export interface Snapshot {
  cloud?: boolean;
  inherited_effort?: boolean;
  constraints?: Policy;
  policy: Policy;
  models: Model[];
  usage: Usage[];
  agents: Agent[];
  benchmark?: BenchmarkRow[];
  supported_policy_fields?: string[];
}

export interface Decision {
  effort_source?: "provider_managed" | "requested";
  account_id?: string | null;
  status: "selected" | "blocked" | "unverified";
  provider: Provider | null;
  model: string | null;
  effort: string | null;
  speed: string | null;
  reason: string;
}

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}
function strings(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(v => typeof v === "string" && !!v.trim());
}
function provider(value: unknown): value is Provider {
  return value === "claude" || value === "codex";
}
function supportedEffort(kind: Provider, effort: string) {
  return ["low", "medium", "high", kind === "codex" ? "xhigh" : "max"].includes(effort);
}
function snapshot(value: unknown): Snapshot {
  if (!record(value) || !record(value.policy) || !Array.isArray(value.models) ||
      !Array.isArray(value.usage) || !Array.isArray(value.agents)) {
    throw new Error("Invalid routing data. Refresh before editing.");
  }
  const constraints = value.constraints;
  if (constraints != null && (!record(constraints) ||
      ["model", "effort", "speed"].some(k => k in constraints && typeof constraints[k] !== "string") ||
      ["allowed", "denied"].some(k => k in constraints && !strings(constraints[k])) ||
      ("pinned" in constraints && typeof constraints.pinned !== "boolean"))) {
    throw new Error("Invalid destination constraints. Reload models.");
  }
  const p = value.policy;
  if (["profile", "model", "effort", "speed"].some(k => k in p && typeof p[k] !== "string") ||
      ["preferred", "fallbacks", "denied", "allowed"].some(k => k in p && !strings(p[k])) ||
      ("pinned" in p && typeof p.pinned !== "boolean") || ("provider" in p && !provider(p.provider)) ||
      ("role_defaults" in p && (!record(p.role_defaults) || Object.values(p.role_defaults).some(r => !record(r) ||
        [r.model, r.effort].some(v => v !== undefined && typeof v !== "string"))))) {
    throw new Error("Unsupported routing policy. Refresh to check the stored values.");
  }
  return {
    // Keep any additional fields intact. A save replaces the entire override.
    policy: p,
    cloud: value.cloud === true,
    inherited_effort: value.inherited_effort === true,
    constraints: constraints ?? undefined,
    supported_policy_fields: strings(value.supported_policy_fields) ? value.supported_policy_fields : [],
    models: value.models.filter(m => record(m) && provider(m.provider) && typeof m.account_id === "string" &&
      typeof m.id === "string" && m.id.trim() && strings(m.efforts) && strings(m.speeds))
      .map((m: Model) => ({ ...m, efforts: m.efforts.filter(e => supportedEffort(m.provider, e)) })),
    usage: value.usage.filter(u => record(u) && provider(u.provider) && typeof u.account_id === "string"),
    agents: value.agents.filter(a => record(a) && provider(a.provider) && typeof a.thread_id === "string"),
    benchmark: record(value.benchmark) && value.benchmark.status === "ok" && Array.isArray(value.benchmark.rows)
      ? value.benchmark.rows.filter(row => record(row) &&
          [row.config, row.phase, row.injection].every(v => typeof v === "string"))
      : undefined,
  };
}

export async function getRouting(scope: Scope, accountId?: string, cloud?: boolean) {
  const input = { ...scope, ...(accountId && { account_id: accountId }), ...(cloud !== undefined && { cloud }) };
  return snapshot(await invoke("orchestration_get", { input }));
}

// T191 extends the local creation request. Keep default and cloud requests
// on the existing dispatch path, with the actual launch destination checked
// here as well as in the picker.
export function workerApi(base: Pick<typeof api, "threadCreate">, effort: string): Pick<typeof api, "threadCreate"> {
  if (!effort) return base;
  return {
    threadCreate(req) {
      if (req.cloud) throw new Error("Cloud workers cannot override effort.");
      const options = { ...req, effort };
      return base.threadCreate(options);
    },
  };
}
export async function setRouting(scope: Scope, policy: Policy, cloud?: boolean) {
  return snapshot(await invoke("orchestration_set", { input: { ...scope, policy, ...(cloud !== undefined && { cloud }) } }));
}
export async function previewRouting(scope: Scope, backend: Provider, policy?: Policy, accountId?: string, context: { cloud?: boolean; preview_kind?: "policy"; task?: { visual: boolean } } = {}): Promise<Decision> {
  const input = { ...scope, ...context, provider: backend, ...(accountId && { account_id: accountId }), ...(policy && { policy }) };
  const result = await invoke<Decision>("orchestration_preview", { input });
  if (result?.status === "unverified" && (scope.scope !== "project" || context.preview_kind === "policy" ||
      !accountId || result.account_id !== accountId || result.provider !== backend || policy?.model || policy?.effort ||
      result.model !== null || result.effort !== null || result.speed !== "standard")) {
    throw new Error("Invalid CLI default for this destination.");
  }
  if (!result || !["selected", "blocked", "unverified"].includes(result.status) || typeof result.reason !== "string" ||
      (result.status === "selected" && (!result.model || result.provider !== backend ||
        (accountId && result.account_id !== undefined && result.account_id !== accountId) ||
        [result.model, result.effort, result.speed].some(v => v !== null && (typeof v !== "string" || !v.trim()))))) {
    throw new Error("Invalid routing preview. Check the selected provider.");
  }
  return result;
}

// Refresh cached eligibility at its earliest expiry, including a preview
// that is still waiting on the desktop. Timers have a signed 32-bit limit.
export function onCoverageExpiry(models: Model[], refresh: () => void) {
  const until = Math.min(...models.map(m => m.expires_at_ms ?? Infinity));
  if (!Number.isFinite(until)) return;
  const timer = setTimeout(refresh, Math.min(2147483647, Math.max(1, until - Date.now())));
  return () => clearTimeout(timer);
}

// No CLI aliases or built-in model catalogue. Only use positive availability
// evidence for the relevant account, even when two accounts share a provider.
export function available(model: Model) {
  return model.available === true && (model.expires_at_ms == null || model.expires_at_ms > Date.now()) && /^[a-z0-9][a-z0-9._\[\]:-]{0,159}$/i.test(model.id) &&
    !/fable|^auto$/i.test(model.id) && model.speeds.includes("standard") &&
    [model.verified, model.account_available, model.subscription_included].every(v => v === undefined || v === true) &&
    [model.paid, model.requires_credits, model.extra_usage, model.requires_extra_usage, model.fable].every(v => v === undefined || v === false) &&
    (model.billing === undefined || model.billing === "subscription");
}

export function automatic(model: Model) {
  return available(model) && !model.legacy && model.current !== false && model.auto !== false;
}

// Mirrors the backend (orchestration::standard_model and standard_policy): a generic Claude
// `opus` names the standard Opus ID. This is a name, never evidence that an account has it.
export const STANDARD_OPUS = "claude-opus-5-6";
export function standardModel(id: string): string {
  const name = id.trim().toLowerCase();
  return name === "opus" ? STANDARD_OPUS : name === "opus[1m]" ? STANDARD_OPUS + "[1m]" : id;
}
// The policy as routing reads it. A generic entry in allowed or denied also covers the exact ID.
export function standardPolicy(p: Policy, provider?: Provider): Policy {
  if (provider === "codex" || p.provider === "codex") return p;
  const exact = (ids?: string[]) => ids?.map(standardModel);
  const both = (ids?: string[]) => ids && [...new Set([...ids, ...ids.map(standardModel)])];
  const out: Policy = { ...p };
  if (p.model) out.model = standardModel(p.model);
  if (p.preferred) out.preferred = exact(p.preferred);
  if (p.fallbacks) out.fallbacks = exact(p.fallbacks);
  if (p.allowed) out.allowed = both(p.allowed);
  if (p.denied) out.denied = both(p.denied);
  if (p.role_defaults) {
    out.role_defaults = Object.fromEntries(Object.entries(p.role_defaults).map(([role, route]) =>
      [role, route?.model ? { ...route, model: standardModel(route.model) } : route])) as Policy["role_defaults"];
  }
  return out;
}

// Shared eligibility, mirroring the backend's guard_base. A Claude `[1m]` ID is its base model
// with a larger context, so it answers to a denial or restriction of the base ID too.
export function contextBase(id: string): string | undefined {
  return id.length > 4 && id.slice(-4).toLowerCase() === "[1m]" ? id.slice(0, -4) : undefined;
}
// Whether the policy's denials cover this ID: by name, through a generic `opus` entry, or
// through the base of a `[1m]` variant.
export function deniedBy(p: Pick<Policy, "denied" | "provider"> | undefined, id: string, provider?: Provider): boolean {
  if (!p?.denied) return false;
  const codex = provider === "codex" || p.provider === "codex";
  if (codex) return p.denied.includes(id);
  // Claude IDs are lowercase, so a denial counts in any letter case.
  const name = (v: string) => standardModel(v).toLowerCase();
  const list = p.denied.map(name);
  const base = contextBase(name(id));
  return list.includes(name(id)) || (base !== undefined && list.includes(base));
}
// A `[1m]` variant whose base row on the same account is paid or unavailable. An open or
// confirmed row for the variant itself never outvotes it.
export function restrictedBase(model: Model, models: Model[]): boolean {
  const base = model.provider === "claude" ? contextBase(model.id)?.toLowerCase() : undefined;
  return base !== undefined && models.some(m => m.provider === model.provider && m.account_id === model.account_id &&
    m.id.toLowerCase() === base && (m.account_available === false || m.subscription_included === false ||
      [m.paid, m.requires_credits, m.extra_usage, m.requires_extra_usage, m.fable].some(v => v !== undefined && v !== false) ||
      (m.billing !== undefined && m.billing !== "unknown" && m.billing !== "subscription")));
}
// The one test every picker, list and validation uses for "this model can be chosen".
export function usable(model: Model, models: Model[]): boolean {
  return available(model) && !restrictedBase(model, models);
}

export function policyProblem(draft: Policy, models: Model[], provider?: Provider): string {
  const p = standardPolicy(draft, provider);
  if (p.max_parallel != null && (!Number.isSafeInteger(p.max_parallel) || p.max_parallel < 0 || p.max_parallel > 64)) {
    return "Parallel workers must be a whole number from 0 to 64.";
  }
  if (p.max_retries != null && (!Number.isSafeInteger(p.max_retries) || p.max_retries < 0)) {
    return "Retries must be a nonnegative whole number.";
  }
  for (const [role, route] of Object.entries(p.role_defaults ?? {})) {
    const problem = policyProblem({ model: route.model, effort: route.effort, denied: p.denied }, models, provider);
    if (problem) return role + " · " + problem;
  }
  if (p.profile && !profiles.some(profile => profile === p.profile)) return "Unsupported profile. Choose another profile or inherit.";
  if (p.speed && p.speed !== "standard") return "Only standard speed is supported.";
  if (p.pinned && !p.model) return "Choose a model to pin.";
  const requested = [...(p.preferred ?? []), ...(p.fallbacks ?? [])];
  if (new Set(requested).size !== requested.length) return "A model can appear only once in the routing order.";
  const choices = models.filter(m => usable(m, models));
  for (const id of requested) {
    if (!choices.some(m => m.id === id && automatic(m))) return id + " is unavailable for automatic routing.";
  }
  if (p.model) {
    if (!p.pinned && choices.some(m => m.id === p.model) && !choices.some(m => m.id === p.model && automatic(m))) {
      return "This model requires an explicit pin.";
    }
    requested.push(p.model);
  }
  for (const id of requested) {
    if (deniedBy(p, id, provider)) return id + " is denied. Remove the conflict before saving.";
    if (!choices.some(m => m.id === id)) return id + " is unavailable. Choose a supported model or remove it.";
  }
  if (p.effort && !choices.some(m => (!p.model || m.id === p.model) && m.efforts.includes(p.effort!))) {
    return "Unsupported effort. Choose an available effort or inherit.";
  }
  return "";
}

// Preview is advisory. Never copy a substituted or unverified selection into
// an explicit thread request, even if the backend reports it as selected.
export function decisionProblem(d: Decision, request: Policy, models: Model[], explicit = true): string {
  const p = standardPolicy(request, d.provider ?? undefined);
  const exact = explicit || p.pinned;
  if (d.status === "blocked") return d.reason || "Routing blocked.";
  if (exact && p.model && p.model !== d.model) return "The preview did not select the requested model.";
  if (d.model && (deniedBy(p, d.model, d.provider ?? undefined) || (p.allowed && !p.allowed.includes(d.model)))) return "The preview selected a denied model.";
  if (d.speed && d.speed !== "standard") return "The preview selected an unsupported speed.";
  if (exact && p.effort && d.effort !== p.effort) return "The preview did not select the requested effort.";
  if (d.model && !models.some(m => (exact && p.model ? available(m) : automatic(m)) && !restrictedBase(m, models) && m.provider === d.provider && m.id === d.model &&
    (!d.effort || m.efforts.includes(d.effort)))) return "The selection is unverified for this account or effort.";
  return "";
}

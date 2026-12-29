// A link into the Plan tab from elsewhere in Council: the board, one card on it, one part of the design tree or one design doc.
import { app } from "../state.svelte";

export interface PlanTarget { projectId: string; card?: string; part?: string; doc?: string }
/** Where the next Plan that opens goes. The Plan takes it, so that it counts once. */
export const planLink = $state<{ to: PlanTarget | null }>({ to: null });
export function openPlan(projectId: string, to: Omit<PlanTarget, "projectId">) {
  planLink.to = { projectId, ...to };
  app.view = { kind: "project", id: projectId, section: "design" };
}

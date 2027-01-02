// A decision about a picture, told to the coordinator in the project chat.
import { api, type Project } from "../api.svelte";
import { tellCoordinator } from "../pictureNotes";
import { SCOPES, VERDICTS, type Decision } from "./decisions";
import { shortHash } from "./gallery";
import type { Studio } from "./studio.svelte";

/** Resolves with what to tell the user. */
export async function sendDecision(studio: Studio, project: Project, d: Decision): Promise<string> {
  const media = studio.snapshot?.media.find(m => m.id === d.media?.id);
  // A changed file isn't what the decision was about.
  const same = !!media && media.sha256 === d.media?.sha256;
  const { revision } = studio.snapshot ?? {};
  const facts = [media?.path ?? `media ID ${d.media?.id}`, d.media ? `version ${shortHash(d.media.sha256)}` : "", media && !same ? "the file has changed since" : ""].filter(Boolean).join(", ");
  const more = [d.alternatives && `Also considered: ${d.alternatives}`, d.tradeoffs && `What it costs: ${d.tradeoffs}`, d.thread && `Discussed in: ${d.thread}`].filter(Boolean);
  const said = await tellCoordinator(project, pictured =>
    `My design decision on the ${media?.kind === "video" ? "video" : "picture"}${media ? ` "${media.title}"` : ""} in the Design Studio (${facts}).${pictured ? " A copy is attached." : ""}\n\n` +
    [`${SCOPES[d.scope]}: ${VERDICTS[d.verdict]}.`, `Why: ${d.reason}`, ...more].join("\n"),
    same && media.kind === "image" && revision ? async () => api.chatImageAdd(await api.designMedia(studio.projectId, revision, media.path)) : undefined);
  studio.markSent(d.id);
  return said;
}

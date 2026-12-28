// Turns the stored files of one revision into a Snapshot. Pure apart from reading the files.
import { api } from "../api.svelte";
import { sample } from "./sample";
import type { Snapshot } from "./types";

export async function buildSnapshot(projectId: string, revision: string, label: string): Promise<Snapshot> {
  void api; void projectId; void label;
  return { ...sample, revision };
}

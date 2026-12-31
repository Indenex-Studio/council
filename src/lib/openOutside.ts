// Buttons that open something outside Council. When it doesn't open, the window's error banner says so.
import { api } from "./api.svelte";
import { app } from "./state.svelte";

const report = (opening: Promise<unknown>) => void opening.catch(e => (app.error = `It didn't open: ${e instanceof Error ? e.message : e}`));

export const openGithub = (url: string) => report(api.openGithub(url));
export const openFile = (projectId: string, name: string) => report(api.fileOpenExternal(projectId, name));

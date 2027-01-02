// What the assistant is told about the page that is open beside it, so that "this card" means something.
import { projects } from "./projects.svelte";
import { trail } from "./back.svelte";
import { app } from "./state.svelte";

const SECTIONS: Record<string, string> = {
  chat: "Project chat", group: "Group chat", files: "Files", artifacts: "Artifacts", settings: "Project settings", new_thread: "New thread", board: "Board",
  visuals: "Studio", knowledge: "Knowledge", parking: "Parking lot", orchestration: "Operations", review: "Review", map: "Map", timeline: "Timeline",
  inbox: "Inbox", design: "Design",
};

export interface Page {
  /** For the user. */
  label: string;
  /** For the assistant, which needs the IDs too. */
  text: string;
}

/** Null where there is nothing of a project to talk about. */
export function pageNow(): Page | null {
  const v = app.view;
  const id = v.kind === "project" ? v.id : v.kind === "thread" ? v.projectId : null;
  const project = projects.list.find(p => p.id === id);
  if (!project) return null;
  const on: string[] = [];
  let ids = `project id ${project.id}`;
  if (v.kind === "thread") {
    const t = projects.threads[project.id]?.find(t => t.id === v.id);
    on.push(t ? `T${t.number} ${t.title}` : "Thread");
  } else if (v.kind === "project") {
    on.push(SECTIONS[v.section] ?? v.section);
    const place = v.section === "design" && trail.studio?.projectId === id ? trail.studio.place : null;
    if (place) {
      on.push(place.tab === "library" ? "Pages" : place.tab[0].toUpperCase() + place.tab.slice(1));
      const plan = place.tab === "plan" && trail.plan?.projectId === id ? trail.plan.spot : null;
      if (plan?.name) on.push(plan.name);
      if (place.subject) ids += `, open: ${place.subject}`;
      if (plan?.part) ids += `, part id ${plan.part}`;
      if (plan?.doc) ids += `, doc id ${plan.doc}`;
    }
  }
  // The IDs first: a long title is cut at its end.
  return { label: `${project.name} · ${on.join(" · ")}`, text: `${project.name} (${ids}): ${on.join(", ")}` };
}

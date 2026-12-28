// Read-only project data for the redesign (PR #131). How to use it: docs/ui131-data.md.
export { buildProjectModel, DASHBOARD_FRESH_MS } from "./model";
export { CLOCK_SLACK_MS, exactRevision, signoffSha, STREAM_QUIET_MS } from "./evidence";
export {
  attention, counts, selectCommand, selectMap, selectMonitor, selectReview, selectReviews, selectTimeline, selectWorkers, traceBlocking,
} from "./selectors";
export type * from "./types";
export type {
  Attention, BlockingTrace, CommandData, Counts, MapData, MapEdge, MapNode, MonitorData, MonitorRow, ReviewData, TimelineData, WorkersData,
} from "./selectors";

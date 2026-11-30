import type { PipelineProgressEvent, QueueTask } from "../../types";

export function belongsToTask(event: PipelineProgressEvent, task: QueueTask): boolean {
  return event.videoId === task.videoId && (!event.taskId || event.taskId === task.id) && event.timestamp >= task.createdAt;
}

/** Keep complete streamed text without retaining one React/log row per token. */
export function appendProgressEvent(previous: PipelineProgressEvent[], event: PipelineProgressEvent): PipelineProgressEvent[] {
  if (event.streamChunk) {
    let index = previous.length - 1;
    for (; index >= 0; index--) {
      const candidate = previous[index];
      if (candidate.videoId === event.videoId && candidate.taskId === event.taskId && candidate.stage === event.stage) break;
    }
    const prior = previous[index];
    if (prior?.streamChunk) {
      const combined = { ...event, streamChunk: event.progress >= 1 ? event.streamChunk : prior.streamChunk + event.streamChunk };
      return [...previous.slice(0, index), ...previous.slice(index + 1), combined].slice(-500);
    }
  }
  return [...previous.slice(-499), event];
}

export function stablePreview(path: string | null | undefined): string {
  if (!path || /(?:^|[\\/])\.(?:extract|detail)[_-]/i.test(path)) return "";
  return path;
}

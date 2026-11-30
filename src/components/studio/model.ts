import type { VideoRecord } from "../../types";
export type { ExportedClip, TaskKind } from "../../types";

/** Older records may not yet have the traces newly written by the pipeline. */
export interface ModelTrace {
  renderedPrompt?: string;
  renderedSystemPrompt?: string;
  estimatedCostRmb?: number;
}

export type StudioVideo = VideoRecord & {
  extraction: (NonNullable<VideoRecord["extraction"]> & { pickerConfig?: unknown }) | null;
};
export type StudioMode = "timeline" | "overview" | "process" | "gallery" | "ask";
export type ActionResult<T> = { ok: true; value: T } | { ok: false };
export type PerformAction = <T>(
  key: string,
  task: () => Promise<T>,
  successMessage?: string,
) => Promise<ActionResult<T>>;

export interface SeekRequest {
  sec: number;
  sequence: number;
  play: boolean;
}

export interface StoryItem {
  id: string;
  startSec: number;
  endSec: number;
  kind: "timeline" | "highlight" | "detail";
  title: string;
  description: string;
}

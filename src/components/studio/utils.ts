import type { DetailSegment, FrameItem } from "../../types";
import type { StoryItem, StudioVideo } from "./model";

export function clock(sec: number): string {
  const seconds = Math.max(0, Math.floor(Number.isFinite(sec) ? sec : 0));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = String(seconds % 60).padStart(2, "0");
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}`
    : `${String(minutes).padStart(2, "0")}:${rest}`;
}

export function parseTime(text: string): number | null {
  const value = text.trim();
  if (/^\d+(?:\.\d+)?$/.test(value)) {
    const sec = Number(value);
    return Number.isFinite(sec) ? sec : null;
  }
  const parts = value.split(":");
  if (parts.length < 2 || parts.length > 3) return null;
  if (!parts.every((part) => /^\d+(?:\.\d+)?$/.test(part))) return null;
  if (parts.slice(1).some((part) => Number(part) >= 60)) return null;
  if (parts.slice(0, -1).some((part) => part.includes("."))) return null;
  const sec = parts.reduce((total, part) => total * 60 + Number(part), 0);
  return Number.isFinite(sec) ? sec : null;
}

export function clampTime(sec: number, duration: number): number {
  return Math.max(0, Math.min(Number.isFinite(sec) ? sec : 0, duration > 0 ? duration : 0));
}

export function validRange(start: number, end: number, duration: number): boolean {
  return Number.isFinite(start) && Number.isFinite(end) && start >= 0 && end > start
    && (duration <= 0 || end <= duration);
}

export function validSegments(segments: DetailSegment[], duration: number): boolean {
  const ids = new Set<string>();
  return segments.every((segment) => {
    const id = segment.id.trim();
    if (!id || ids.has(id)) return false;
    ids.add(id);
    return Boolean(segment.label.trim() && segment.reason.trim())
      && ["high", "medium", "low"].includes(segment.priority)
      && validRange(segment.startSec, segment.endSec, duration);
  });
}

export function videoTags(video: StudioVideo): string[] {
  return Array.from(new Set([
    ...(video.enriched?.mergedTags ?? []),
    ...(video.overview?.tags ?? []),
    ...video.detailResults.flatMap((result) => result.extraTags),
    ...(video.manualTags ?? []),
  ].map((tag) => tag.trim()).filter(Boolean)));
}

export function storyItems(video: StudioVideo): StoryItem[] {
  const timeline: StoryItem[] = (video.overview?.timeline ?? []).map((item, index) => ({
    ...item, id: `timeline-${index}`, kind: "timeline", title: item.summary, description: "",
  }));
  const highlights: StoryItem[] = (video.overview?.highlights ?? []).map((item, index) => ({
    ...item, id: `highlight-${index}`, kind: "highlight", description: item.reason,
  }));
  const details: StoryItem[] = video.detailResults.map((item, index) => ({
    id: `detail-${item.segmentId}-${index}`, startSec: item.startSec, endSec: item.endSec,
    kind: "detail", title: item.label, description: item.detailedDescription,
  }));
  return [...timeline, ...highlights, ...details]
    .filter((item) => validRange(item.startSec, item.endSec, 0))
    .sort((a, b) => a.startSec - b.startSec || a.endSec - b.endSec || a.id.localeCompare(b.id));
}

/** Prefer the narrowest current segment, so an overlapping detail card remains visible. */
export function activeStory(items: StoryItem[], sec: number): StoryItem | undefined {
  return items.filter((item) => sec >= item.startSec && sec < item.endSec)
    .sort((a, b) => (a.endSec - a.startSec) - (b.endSec - b.startSec)
      || ({ detail: 0, highlight: 1, timeline: 2 }[a.kind] - { detail: 0, highlight: 1, timeline: 2 }[b.kind]))[0];
}

export function isInputTarget(target: EventTarget | null, includeNativeControls = true): boolean {
  const fields = "input, textarea, select, [contenteditable]:not([contenteditable='false']), [role='textbox'], [role='dialog']";
  return target instanceof Element && Boolean(target.closest(
    includeNativeControls ? `${fields}, button, a, video, audio, [role='slider']` : fields,
  ));
}

export function frameRejectionKey(frame: FrameItem): string {
  const reason = `${frame.note} ${frame.kind}`.toLowerCase();
  if (/relative|相对/.test(reason)) return "studio.gallery.rejection.relative";
  if (/dark|luma_low|underexpos|过暗/.test(reason)) return "studio.gallery.rejection.dark";
  if (/bright|luma_high|overexpos|过曝/.test(reason)) return "studio.gallery.rejection.bright";
  if (/flat|contrast|过平|低对比/.test(reason)) return "studio.gallery.rejection.flat";
  if (/blur|sharp|模糊/.test(reason)) return "studio.gallery.rejection.blur";
  return "studio.gallery.rejection.other";
}

export function imageName(path: string): string {
  return path.split(/[\\/]/).pop() || "frame.jpg";
}

export function numberText(value: number | undefined, digits = 1): string {
  return value === undefined || !Number.isFinite(value) ? "—" : value.toFixed(digits);
}

export function totalUsage(video: StudioVideo): { tokens: number; cost: number | undefined } {
  const results = [video.overview, ...video.detailResults, video.enriched].filter((result) => result !== null);
  const recordedCosts = results.flatMap((result) => result.estimatedCostRmb === undefined ? [] : [result.estimatedCostRmb]);
  return {
    tokens: results.reduce((total, result) => total + result.usage.totalTokens, 0),
    cost: recordedCosts.length > 0 ? recordedCosts.reduce((total, cost) => total + cost, 0) : undefined,
  };
}

export interface TimestampPart { text: string; sec?: number }

/** Only syntactically valid bracketed timestamps become clickable citations. */
export function timestampParts(content: string): TimestampPart[] {
  const pattern = /\[(\d{1,5}:[0-5]\d(?::[0-5]\d)?)\]/g;
  const parts: TimestampPart[] = [];
  let cursor = 0;
  for (const match of content.matchAll(pattern)) {
    const index = match.index ?? 0;
    if (index > cursor) parts.push({ text: content.slice(cursor, index) });
    const sec = parseTime(match[1]);
    parts.push(sec === null ? { text: match[0] } : { text: match[0], sec });
    cursor = index + match[0].length;
  }
  if (cursor < content.length) parts.push({ text: content.slice(cursor) });
  return parts;
}

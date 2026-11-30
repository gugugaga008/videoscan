import { collectVideoTags, type VideoRecord } from "../../types";
import type { LibraryScope } from "./ProjectSidebar";

export function normalizeFolder(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "").toLocaleLowerCase();
}

export function isInFolder(video: VideoRecord, path: string): boolean {
  const folder = normalizeFolder(path);
  const source = normalizeFolder(video.sourceFolder || video.filePath.slice(0, Math.max(video.filePath.lastIndexOf("/"), video.filePath.lastIndexOf("\\"))));
  return source === folder || source.startsWith(`${folder}/`);
}

export function inLibraryScope(video: VideoRecord, scope: LibraryScope): boolean {
  switch (scope.kind) {
    case "project": return video.projectId === scope.id;
    case "folder": return isInFolder(video, scope.path);
    case "starred": return video.starred;
    case "recent": return video.status === "completed";
    case "unassigned": return !video.projectId || video.projectId === "default";
    default: return true;
  }
}

export interface LibraryFilters {
  query: string; status: string; starred: boolean; tags: string[]; duration: string; sort: string;
}
export function filterLibraryVideos(videos: VideoRecord[], filter: LibraryFilters): VideoRecord[] {
  const needle = filter.query.trim().toLocaleLowerCase();
  return videos.filter(video => {
    if (filter.status !== "all" && libraryStatus(video.status) !== filter.status) return false;
    if (filter.starred && !video.starred) return false;
    const tags = collectVideoTags(video);
    if (filter.tags.some(tag => !tags.includes(tag))) return false;
    const seconds = video.meta?.duration;
    if (filter.duration !== "all" && (seconds === undefined || !Number.isFinite(seconds))) return false;
    if (filter.duration === "short" && seconds! >= 60) return false;
    if (filter.duration === "medium" && (seconds! < 60 || seconds! > 300)) return false;
    if (filter.duration === "long" && seconds! <= 300) return false;
    return !needle || `${video.filename} ${video.overview?.title ?? ""} ${video.enriched?.enrichedSummary ?? video.overview?.overallSummary ?? ""} ${tags.join(" ")}`.toLocaleLowerCase().includes(needle);
  }).sort((a, b) => filter.sort === "duration" ? (b.meta?.duration ?? 0) - (a.meta?.duration ?? 0) : filter.sort === "filename" ? a.filename.localeCompare(b.filename) : b.updatedAt.localeCompare(a.updatedAt));
}

export function intersectSelection(selected: Set<string>, visibleIds: Set<string>): Set<string> {
  return new Set([...selected].filter(id => visibleIds.has(id)));
}

export function libraryStatus(status: string): "pending" | "active" | "completed" | "failed" {
  if (status === "completed") return "completed";
  if (["error", "failed"].includes(status)) return "failed";
  if (["queued", "running", "extracting", "overviewing", "detailing", "enriching"].includes(status)) return "active";
  return "pending";
}

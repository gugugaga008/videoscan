import { useEffect, useMemo, useState } from "react";
import { ArrowDownWideNarrow, CheckSquare, Clapperboard, FolderPlus, LayoutGrid, List, PanelLeftOpen, Play, Search, Sparkles, Upload, X, ArrowRightLeft } from "lucide-react";
import { useI18n } from "../../i18n";
import { fmtClock, videoCost, videoTokens, type ProjectSummary, type PromptPreset, type ToolStatus, type VideoRecord } from "../../types";
import { VideoCollection, type VideoActions } from "../common/VideoCard";
import { EmptyState } from "../common/UI";
import { presetLabel } from "../prompts/presetHelpers";
import type { LibraryScope } from "./ProjectSidebar";

interface Props {
  videos: VideoRecord[]; scope: LibraryScope; projects: ProjectSummary[]; presets: PromptPreset[];
  toolStatus: ToolStatus | null; importing: boolean; dragActive: boolean; sidebarCollapsed: boolean;
  actions: VideoActions; onImport: (folder: boolean) => void; onBatch: (ids: string[]) => void;
  onMoveBatch: (videos: VideoRecord[]) => void; onExpand: () => void; onDemo: () => void;
}
export function ProjectBrowser({ videos, scope, projects, presets, toolStatus, importing, dragActive, sidebarCollapsed, actions, onImport, onBatch, onMoveBatch, onExpand, onDemo }: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState("updated");
  const [view, setView] = useState<"grid" | "list">(() => { try { return localStorage.getItem("videoscan.libraryView") === "list" ? "list" : "grid"; } catch { return "grid"; } });
  const [selected, setSelected] = useState<Set<string>>(new Set());
  useEffect(() => setSelected(new Set()), [scope]);
  const normalized = (path: string) => path.replace(/\\/g, "/").toLowerCase();
  const scoped = useMemo(() => videos.filter(video => {
    if (scope.kind === "project") return video.projectId === scope.id;
    if (scope.kind === "folder") return normalized(video.sourceFolder) === normalized(scope.path) || normalized(video.sourceFolder).startsWith(normalized(scope.path) + "/");
    if (scope.kind === "starred") return video.starred;
    if (scope.kind === "recent") return video.status === "completed";
    if (scope.kind === "unassigned") return !video.projectId || video.projectId === "default";
    return true;
  }), [videos, scope]);
  const visible = useMemo(() => scoped.filter(video => !query.trim() || `${video.filename} ${video.overview?.title ?? ""} ${video.enriched?.enrichedSummary ?? video.overview?.overallSummary ?? ""}`.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())).sort((a, b) => sort === "duration" ? (b.meta?.duration ?? 0) - (a.meta?.duration ?? 0) : sort === "filename" ? a.filename.localeCompare(b.filename) : b.updatedAt.localeCompare(a.updatedAt)), [scoped, query, sort]);
  const project = scope.kind === "project" ? projects.find(item => item.id === scope.id) : null;
  const title = scope.kind === "folder" ? scope.path : project?.name ?? t(scope.kind === "project" ? "library.all" : `library.${scope.kind}`);
  const preset = presets.find(item => item.id === (project?.defaultPresetId || "general"));
  const pending = scoped.filter(video => video.status !== "completed" && !["extracting", "overviewing", "detailing", "enriching"].includes(video.status));
  const selectedVideos = visible.filter(video => selected.has(video.id));
  const totalDuration = scoped.reduce((sum, video) => sum + (video.meta?.duration ?? 0), 0);
  const tokens = scoped.reduce((sum, video) => sum + videoTokens(video), 0);
  const cost = scoped.reduce((sum, video) => sum + videoCost(video), 0);
  const setList = (mode: "grid" | "list") => { setView(mode); try { localStorage.setItem("videoscan.libraryView", mode); } catch { /* Optional view preference. */ } };
  return <section className="main-view project-browser"><div className="scroll-pane">
    <div className="hero-strip"><div className="hero-heading">{sidebarCollapsed && <button className="icon-btn" title={t("library.expandSidebar")} onClick={onExpand}><PanelLeftOpen size={19}/></button>}<div><div className="hero-title-row"><h1 title={title}>{title}</h1>{scope.kind === "folder" ? <span className="badge badge-info">{t("library.folderView")}</span> : preset && <span className="badge badge-info">{t("library.presetBadge", { name: presetLabel(preset, t) })}</span>}</div><p className="hero-meta mono">{t("library.batchSummary", { duration: fmtClock(totalDuration), completed: scoped.filter(video => video.status === "completed").length, count: scoped.length, tokens: tokens.toLocaleString(), cost: cost.toFixed(3) })}</p></div></div><div className="actions"><button className="btn btn-sm btn-soft" onClick={onDemo}><Sparkles size={13}/>{t("anim.demo")}</button><button className="btn btn-primary btn-sm" disabled={!pending.length} onClick={() => onBatch(pending.map(video => video.id))}><Play size={13}/>{t("library.batchAnalyze")}</button></div></div>
    <button className={`drop-zone ${dragActive ? "drag-active" : ""}`} disabled={importing} onClick={() => onImport(false)}><Upload size={22}/><span><strong>{t(dragActive ? "library.dropActive" : "library.drop")}</strong><small>{t("library.dropHint")}</small></span><span className={`badge badge-${toolStatus?.ffmpegFound && toolStatus.ffprobeFound ? "success" : "warn"}`}>{t(toolStatus?.ffmpegFound && toolStatus.ffprobeFound ? "library.ffmpegReady" : "library.ffmpegMissing")}</span></button>
    <div className="browser-toolbar"><div className="inline-search"><Search size={15}/><input aria-label={t("library.search")} placeholder={t("library.search")} value={query} onChange={event => setQuery(event.target.value)}/>{query && <button className="icon-btn" title={t("common.clear")} onClick={() => setQuery("")}><X size={13}/></button>}</div><span className="text-muted small">{t("common.videos", { count: visible.length })}</span><div className="toolbar-spacer"/><label className="sort-select"><ArrowDownWideNarrow size={14}/><select aria-label={t("common.sort")} value={sort} onChange={event => setSort(event.target.value)}>{["updated", "duration", "filename"].map(key => <option key={key} value={key}>{t(`common.${key}`)}</option>)}</select></label><div className="segmented"><button className={view === "grid" ? "active" : ""} aria-label={t("library.grid")} title={t("library.grid")} onClick={() => setList("grid")}><LayoutGrid size={16}/></button><button className={view === "list" ? "active" : ""} aria-label={t("library.list")} title={t("library.list")} onClick={() => setList("list")}><List size={17}/></button></div></div>
    {selectedVideos.length > 0 && <div className="selection-toolbar"><CheckSquare size={16}/><strong>{t("library.selectedCount", { count: selectedVideos.length })}</strong><button className="btn btn-sm" onClick={() => setSelected(new Set(visible.map(video => video.id)))}>{t("common.selectAll")}</button><div className="toolbar-spacer"/><button className="btn btn-sm" onClick={() => onMoveBatch(selectedVideos)}><ArrowRightLeft size={13}/>{t("library.moveTo")}</button><button className="btn btn-primary btn-sm" onClick={() => onBatch(selectedVideos.map(video => video.id))}><Play size={13}/>{t("library.queueSelected")}</button><button className="icon-btn" title={t("common.deselect")} onClick={() => setSelected(new Set())}><X size={16}/></button></div>}
    {!visible.length ? <EmptyState icon={Clapperboard} title={t(scoped.length ? "library.noMatch" : "library.emptyTitle")} description={t("library.emptyHint")}><button className="btn btn-primary" disabled={importing} onClick={() => onImport(false)}><Upload size={15}/>{t("library.importVideos")}</button><button className="btn" disabled={importing} onClick={() => onImport(true)}><FolderPlus size={15}/>{t("library.importFolder")}</button></EmptyState> : <VideoCollection videos={visible} actions={actions} list={view === "list"} selected={selected} onSelect={(id, checked) => setSelected(previous => { const next = new Set(previous); if (checked) next.add(id); else next.delete(id); return next; })}/>}
  </div></section>;
}

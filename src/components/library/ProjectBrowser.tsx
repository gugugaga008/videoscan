import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowDownWideNarrow, ArrowRightLeft, CheckSquare, Clapperboard, FolderPlus, LayoutGrid, List, PanelLeftOpen, Play, Search, Star, Tags, Trash2, Upload, X } from "lucide-react";
import { useI18n } from "../../i18n";
import { collectVideoTags, fmtClock, videoCost, videoTokens, type ProjectSummary, type PromptPreset, type ToolStatus, type VideoRecord } from "../../types";
import { VideoCollection, type VideoActions } from "../common/VideoCard";
import { EmptyState } from "../common/UI";
import { presetLabel } from "../prompts/presetHelpers";
import type { LibraryScope } from "./ProjectSidebar";
import { filterLibraryVideos, inLibraryScope, intersectSelection, libraryStatus } from "./filters";

interface Props {
  videos: VideoRecord[]; scope: LibraryScope; projects: ProjectSummary[]; presets: PromptPreset[];
  toolStatus: ToolStatus | null; importing: boolean; dragActive: boolean; sidebarCollapsed: boolean;
  actions: VideoActions; onImport: (folder: boolean) => void; onBatch: (ids: string[]) => void;
  onMoveBatch: (videos: VideoRecord[]) => void; onDeleteBatch: (videos: VideoRecord[]) => void;
  onExpand: () => void;
}
const statuses = ["all", "pending", "active", "completed", "failed"] as const;
type StatusFilter = typeof statuses[number];

export function ProjectBrowser({ videos, scope, projects, presets, toolStatus, importing, dragActive, sidebarCollapsed, actions, onImport, onBatch, onMoveBatch, onDeleteBatch, onExpand }: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState("updated");
  const [status, setStatus] = useState<StatusFilter>("all");
  const [starred, setStarred] = useState(false);
  const [filterTags, setFilterTags] = useState<string[]>([]);
  const [duration, setDuration] = useState("all");
  const [view, setView] = useState<"grid" | "list">(() => {
    try { return localStorage.getItem("videoscan.libraryView") === "list" ? "list" : "grid"; }
    catch { return "grid"; }
  });
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const selectAllRef = useRef<HTMLInputElement>(null);
  const scoped = useMemo(() => videos.filter(video => inLibraryScope(video, scope)), [videos, scope]);
  const availableTags = useMemo(() => [...new Set(scoped.flatMap(collectVideoTags))].sort((a, b) => a.localeCompare(b)), [scoped]);
  const counts = useMemo(() => {
    const result = { all: scoped.length, pending: 0, active: 0, completed: 0, failed: 0 };
    scoped.forEach(video => result[libraryStatus(video.status)]++);
    return result;
  }, [scoped]);
  const visible = useMemo(() => filterLibraryVideos(scoped, { query, status, starred, tags: filterTags, duration, sort }), [scoped, query, status, starred, filterTags, duration, sort]);
  const visibleIds = useMemo(() => new Set(visible.map(video => video.id)), [visible]);
  const selectedVideos = useMemo(() => visible.filter(video => selected.has(video.id)), [visible, selected]);
  const allSelected = visible.length > 0 && selectedVideos.length === visible.length;
  useEffect(() => setSelected(new Set()), [scope]);
  useEffect(() => {
    setSelected(previous => {
      const next = intersectSelection(previous, visibleIds);
      return next.size === previous.size ? previous : next;
    });
  }, [visibleIds]);
  useEffect(() => { if (selectAllRef.current) selectAllRef.current.indeterminate = selectedVideos.length > 0 && !allSelected; }, [selectedVideos.length, allSelected]);
  useEffect(() => {
    const keydown = (event: KeyboardEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      if (event.defaultPrevented || target?.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])") || document.querySelector("[role='dialog'], [role='menu']")) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
        event.preventDefault(); setSelected(new Set(visible.map(video => video.id)));
      } else if (event.key === "Escape") {
        event.preventDefault(); setSelected(new Set());
      } else if (event.key === "Delete" && selectedVideos.length) {
        event.preventDefault(); onDeleteBatch(selectedVideos);
      }
    };
    window.addEventListener("keydown", keydown);
    return () => window.removeEventListener("keydown", keydown);
  }, [visible, selectedVideos, onDeleteBatch]);
  const project = scope.kind === "project" ? projects.find(item => item.id === scope.id) : null;
  const title = scope.kind === "folder" ? scope.path : project?.name ?? t(scope.kind === "project" ? "library.all" : `library.${scope.kind}`);
  const preset = presets.find(item => item.id === (project?.defaultPresetId || "general"));
  const pending = visible.filter(video => !["completed", "active"].includes(libraryStatus(video.status)));
  const hasFilters = !!query.trim() || status !== "all" || starred || filterTags.length > 0 || duration !== "all";
  const reset = () => { setQuery(""); setStatus("all"); setStarred(false); setFilterTags([]); setDuration("all"); };
  const toggleAll = () => setSelected(allSelected ? new Set() : new Set(visible.map(video => video.id)));
  const setList = (mode: "grid" | "list") => {
    setView(mode);
    try { localStorage.setItem("videoscan.libraryView", mode); } catch { /* Optional view preference. */ }
  };
  return <section className="main-view project-browser"><div className="scroll-pane">
    <div className="hero-strip">
      <div className="hero-heading">
        {sidebarCollapsed && <button className="icon-btn" aria-label={t("library.expandSidebar")} onClick={onExpand}><PanelLeftOpen size={19}/></button>}
        <div><div className="hero-title-row"><h1 title={title}>{title}</h1>{scope.kind === "folder" ? <span className="badge badge-info">{t("library.folderView")}</span> : preset && <span className="badge badge-info">{t("library.presetBadge", { name: presetLabel(preset, t) })}</span>}</div>
          <p className="hero-meta mono">{t("library.batchSummary", { duration: fmtClock(scoped.reduce((sum, video) => sum + (video.meta?.duration ?? 0), 0)), completed: counts.completed, count: scoped.length, tokens: scoped.reduce((sum, video) => sum + videoTokens(video), 0).toLocaleString(), cost: scoped.reduce((sum, video) => sum + videoCost(video), 0).toFixed(3) })}</p>
        </div>
      </div>
      <button className="btn btn-primary btn-sm" disabled={!pending.length} onClick={() => onBatch(pending.map(video => video.id))}><Play size={13}/>{t("library.batchAnalyze")}</button>
    </div>
    <button className={`drop-zone ${dragActive ? "drag-active" : ""}`} disabled={importing} onClick={() => onImport(false)}><Upload size={22}/><span><strong>{t(dragActive ? "library.dropActive" : "library.drop")}</strong><small>{t("library.dropHint")}</small></span><span className={`badge badge-${toolStatus?.ffmpegFound && toolStatus.ffprobeFound ? "success" : "warn"}`}>{t(toolStatus?.ffmpegFound && toolStatus.ffprobeFound ? "library.ffmpegReady" : "library.ffmpegMissing")}</span></button>
    <div className="browser-toolbar library-toolbar">
      <label className={`library-select-all ${selectedVideos.length ? "has-selection" : ""}`} title={t("library.selectionKeys")}>
        <input ref={selectAllRef} type="checkbox" checked={allSelected} disabled={!visible.length} onChange={toggleAll}/>
        <span>{t(allSelected ? "library.deselectAll" : selectedVideos.length ? "library.selectionFraction" : "library.selectVisible", { selected: selectedVideos.length, count: visible.length })}</span>
      </label>
      <div className="inline-search"><Search size={15}/><input aria-label={t("library.search")} placeholder={t("library.search")} value={query} onChange={event => setQuery(event.target.value)}/>{query && <button className="icon-btn" aria-label={t("common.clear")} onClick={() => setQuery("")}><X size={13}/></button>}</div>
      <div className="toolbar-spacer"/>
      <label className="sort-select"><ArrowDownWideNarrow size={14}/><select aria-label={t("common.sort")} value={sort} onChange={event => setSort(event.target.value)}>{["updated", "duration", "filename"].map(key => <option key={key} value={key}>{t(`common.${key}`)}</option>)}</select></label>
      <div className="segmented">{(["grid", "list"] as const).map(mode => <button key={mode} className={view === mode ? "active" : ""} aria-pressed={view === mode} aria-label={t(`library.${mode}`)} onClick={() => setList(mode)}>{mode === "grid" ? <LayoutGrid size={16}/> : <List size={17}/>}</button>)}</div>
    </div>
    <div className="library-filter-bar">
      <div className="library-status-filters" role="group" aria-label={t("common.status")}>{statuses.map(key => <button key={key} className={`filter-chip ${status === key ? "active" : ""}`} aria-pressed={status === key} onClick={() => setStatus(key)}>{t(`library.filter.${key}`)}<span className="count-pill">{counts[key]}</span></button>)}</div>
      <div className="library-extra-filters">
        <button className={`btn btn-sm ${starred ? "btn-amber" : ""}`} aria-pressed={starred} onClick={() => setStarred(value => !value)}><Star size={13} fill={starred ? "currentColor" : "none"}/>{t("library.onlyStarred")}</button>
        <details className="library-tags-filter"><summary><Tags size={13}/>{t("library.filterTags", { count: filterTags.length })}</summary><div className="library-tags-popover">{availableTags.length ? availableTags.map(tag => <label className="checkbox-row" key={tag}><input type="checkbox" checked={filterTags.includes(tag)} onChange={event => setFilterTags(previous => event.target.checked ? [...previous, tag] : previous.filter(item => item !== tag))}/><span>#{tag}</span></label>) : <p className="text-muted small">{t("library.noFilterTags")}</p>}</div></details>
        <select aria-label={t("library.durationFilter")} value={duration} onChange={event => setDuration(event.target.value)}>{["all", "short", "medium", "long"].map(key => <option key={key} value={key}>{t(`library.duration.${key}`)}</option>)}</select>
        {hasFilters && <button className="text-btn" onClick={reset}>{t("library.resetFilters")}</button>}
        <span className="library-filter-count">{t("library.filterCount", { count: visible.length, total: scoped.length })}</span>
      </div>
    </div>
    {selectedVideos.length > 0 && <div className="selection-toolbar"><CheckSquare size={16}/><strong>{t("library.selectedCount", { count: selectedVideos.length })}</strong>
      <button className="btn btn-sm" onClick={() => setSelected(new Set(visible.filter(video => !selected.has(video.id)).map(video => video.id)))}>{t("library.invertSelection")}</button>
      <button className="btn btn-primary btn-sm" onClick={() => onBatch(selectedVideos.map(video => video.id))}><Play size={13}/>{t("library.analyzeSelected", { count: selectedVideos.length })}</button>
      <button className="btn btn-sm" onClick={() => onMoveBatch(selectedVideos)}><ArrowRightLeft size={13}/>{t("library.moveTo")}</button>
      <button className="btn btn-danger btn-sm" onClick={() => onDeleteBatch(selectedVideos)}><Trash2 size={13}/>{t("library.deleteSelected", { count: selectedVideos.length })}</button>
      <button className="icon-btn" aria-label={t("common.deselect")} title={t("common.deselect")} onClick={() => setSelected(new Set())}><X size={16}/></button>
    </div>}
    {!visible.length ? <EmptyState icon={Clapperboard} title={t(scoped.length ? "library.noMatch" : "library.emptyTitle")} description={t(scoped.length ? "library.noMatchHint" : "library.emptyHint")}>
      {scoped.length ? <button className="btn" onClick={reset}>{t("library.resetFilters")}</button> : <><button className="btn btn-primary" disabled={importing} onClick={() => onImport(false)}><Upload size={15}/>{t("library.importVideos")}</button><button className="btn" disabled={importing} onClick={() => onImport(true)}><FolderPlus size={15}/>{t("library.importFolder")}</button></>}
    </EmptyState> : <VideoCollection videos={visible} actions={actions} list={view === "list"} selected={selected} onSelect={(id, checked) => setSelected(previous => { const next = intersectSelection(previous, visibleIds); if (checked && visibleIds.has(id)) next.add(id); else next.delete(id); return next; })}/>}
  </div></section>;
}

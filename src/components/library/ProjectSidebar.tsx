import { useMemo, useState } from "react";
import { Archive, ChevronDown, ChevronRight, Clock3, Edit3, Film, Folder, FolderOpen, FolderPlus, FolderSync, MoreHorizontal, PanelLeftClose, Play, Plus, Star, Trash2, Upload } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { ProjectSummary, VideoRecord } from "../../types";
import { ContextMenu } from "../common/ContextMenu";
import { isInFolder, normalizeFolder } from "./filters";

export type LibraryScope = { kind: "all" | "starred" | "recent" | "unassigned" } | { kind: "project"; id: string } | { kind: "folder"; path: string };
interface Props {
  projects: ProjectSummary[]; videos: VideoRecord[]; scope: LibraryScope; importing: boolean;
  onScope: (scope: LibraryScope) => void; onImport: (folder: boolean) => void; onSync: () => void;
  onCreate: () => void; onEdit: (project: ProjectSummary) => void; onDelete: (project: ProjectSummary) => void; onCollapse: () => void;
  onRescanFolder: (path: string) => void; onAnalyzeFolder: (path: string) => void;
  onRemoveFolder: (path: string) => void; onError: (error: unknown) => void;
}
interface FolderNode { name: string; path: string; count: number; children: Map<string, FolderNode> }
function makeFolders(paths: string[]) {
  const roots = new Map<string, FolderNode>();
  const unique = Array.from(new Set(paths.filter(Boolean)));
  for (const path of unique) {
    const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
    let nodes = roots; let current = path.startsWith("/") ? "/" : path.startsWith("\\\\") ? "//" : "";
    for (const part of parts) {
      current += (current && !current.endsWith("/") ? "/" : "") + part;
      let node = nodes.get(part);
      if (!node) { node = { name: part, path: current, count: 0, children: new Map() }; nodes.set(part, node); }
      node.count++;
      nodes = node.children;
    }
  }
  return roots;
}
export function ProjectSidebar({ projects, videos, scope, importing, onScope, onImport, onSync, onCreate, onEdit, onDelete, onCollapse, onRescanFolder, onAnalyzeFolder, onRemoveFolder, onError }: Props) {
  const { t } = useI18n();
  const [menu, setMenu] = useState<{ x: number; y: number; project: ProjectSummary } | null>(null);
  const [folderMenu, setFolderMenu] = useState<{ x: number; y: number; path: string } | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const folderPaths = useMemo(() => [...videos.map(video => video.sourceFolder), ...projects.flatMap(project => project.linkedFolders)], [videos, projects]);
  const folders = useMemo(() => makeFolders(folderPaths), [folderPaths]);
  const normalized = normalizeFolder;
  const renderNodes = (nodes: Map<string, FolderNode>, depth = 0) => Array.from(nodes.values()).sort((a, b) => a.name.localeCompare(b.name)).map(node => {
    const hasChildren = node.children.size > 0;
    const closed = collapsed.has(node.path);
    const count = videos.filter(video => isInFolder(video, node.path)).length;
    return <div key={node.path}><div className={`tree-item folder-tree-item ${scope.kind === "folder" && normalized(scope.path) === normalized(node.path) ? "active" : ""}`} style={{ paddingLeft: 7 + Math.min(depth, 7) * 11 }} onContextMenu={event => { event.preventDefault(); event.stopPropagation(); setMenu(null); setFolderMenu({ x: event.clientX, y: event.clientY, path: node.path }); }}>
      <button className="tree-chevron" aria-label={t(closed ? "common.expand" : "common.collapse")} onClick={() => setCollapsed(previous => { const next = new Set(previous); if (next.has(node.path)) next.delete(node.path); else next.add(node.path); return next; })}>{hasChildren ? closed ? <ChevronRight size={12}/> : <ChevronDown size={12}/> : <span/>}</button>
      <button className="tree-folder-target" title={node.path} onClick={() => onScope({ kind: "folder", path: node.path })}><Folder size={14}/><span>{node.name}</span><span className="count-pill">{count}</span></button>
    </div>{hasChildren && !closed && renderNodes(node.children, depth + 1)}</div>;
  });
  const views = [
    { kind: "all", icon: Film, count: videos.length }, { kind: "starred", icon: Star, count: videos.filter(video => video.starred).length },
    { kind: "recent", icon: Clock3, count: videos.filter(video => video.status === "completed").length }, { kind: "unassigned", icon: Archive, count: videos.filter(video => video.projectId === "default").length },
  ] as const;
  return <aside className="sub-sidebar">
    <div className="sidebar-top-actions"><button className="btn btn-primary" disabled={importing} onClick={() => onImport(false)}><Upload size={14}/>{t("library.importVideos")}</button><button className="icon-btn" title={t("library.collapseSidebar")} onClick={onCollapse}><PanelLeftClose size={17}/></button></div>
    <div className="sidebar-import-secondary"><button className="btn btn-sm" disabled={importing} onClick={() => onImport(true)}><FolderPlus size={13}/>{t("library.importFolder")}</button><button className="btn btn-sm" disabled={importing} onClick={onSync} title={t("library.syncHint")}><FolderSync size={13}/>{t("library.sync")}</button></div>
    <div className="sub-section-title">{t("library.smartViews")}</div>
    {views.map(({ kind, icon: Icon, count }) => <button key={kind} className={`tree-item ${scope.kind === kind ? "active" : ""}`} onClick={() => onScope({ kind })}><span className="tree-left"><Icon size={15}/><span>{t(`library.${kind}`)}</span></span><span className="count-pill">{count}</span></button>)}
    <div className="sub-section-title"><span>{t("library.projects")}</span><button className="icon-btn" title={t("library.newProject")} onClick={onCreate}><Plus size={15}/></button></div>
    {projects.filter(project => project.id !== "default").map(project => <div className={`tree-item project-tree-item ${scope.kind === "project" && scope.id === project.id ? "active" : ""}`} key={project.id} onContextMenu={event => { event.preventDefault(); setMenu({ x: event.clientX, y: event.clientY, project }); }}><button className="tree-project-target" onClick={() => onScope({ kind: "project", id: project.id })}><span className="dot" style={{ background: project.color }}/><span>{project.name}</span><span className="count-pill">{project.videoCount}</span></button><button className="icon-btn project-menu" title={t("common.more")} onClick={event => { const rect = event.currentTarget.getBoundingClientRect(); setMenu({ x: rect.right, y: rect.bottom, project }); }}><MoreHorizontal size={14}/></button></div>)}
    {projects.filter(project => project.id !== "default").length === 0 && <p className="sidebar-help">{t("library.noProjects")}</p>}
    <div className="sub-section-title">{t("library.folders")}</div>
    <div className="folder-tree">{folders.size ? renderNodes(folders) : <p className="sidebar-help">{t("library.noFolders")}</p>}</div>
    <div className="sidebar-bottom"><span className="dot"/>{t("common.localFirst")}</div>
    {folderMenu && <ContextMenu x={folderMenu.x} y={folderMenu.y} onClose={() => setFolderMenu(null)} items={[
      { label: t("library.folderOpen"), icon: <FolderOpen size={14}/>, onClick: () => { void api.openInOs(folderMenu.path).catch(onError); } },
      { label: t("library.folderRescan"), icon: <FolderSync size={14}/>, disabled: importing, onClick: () => onRescanFolder(folderMenu.path) },
      { label: t("library.folderAnalyze"), icon: <Play size={14}/>, disabled: !videos.some(video => isInFolder(video, folderMenu.path) && ["idle", "error", "failed", "paused", "extracted", "overview_done", "cancelled"].includes(video.status)), onClick: () => onAnalyzeFolder(folderMenu.path) },
      { label: t("library.folderRemove"), icon: <Trash2 size={14}/>, danger: true, disabled: !videos.some(video => isInFolder(video, folderMenu.path)), onClick: () => onRemoveFolder(folderMenu.path) },
    ]}/>}
    {menu && <ContextMenu x={menu.x} y={menu.y} onClose={() => setMenu(null)} items={[{ label: t("library.editProject"), icon: <Edit3 size={14}/>, onClick: () => onEdit(menu.project) }, { label: t("common.delete"), icon: <Trash2 size={14}/>, danger: true, onClick: () => onDelete(menu.project) }]}/>}
  </aside>;
}

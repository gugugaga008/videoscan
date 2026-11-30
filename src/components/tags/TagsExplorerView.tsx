import { useCallback, useEffect, useMemo, useState } from "react";
import { ArrowDownWideNarrow, Edit3, Library, Merge, Tags, Trash2 } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { collectVideoTags, type MatchMode, type ProjectSummary, type TagStat, type VideoRecord } from "../../types";
import { ContextMenu } from "../common/ContextMenu";
import { Modal } from "../common/Modal";
import { EmptyState, ErrorNotice, Field, Spinner, errorText } from "../common/UI";
import { frontendErrorText } from "../common/frontendErrors";
import { VideoCollection, type VideoActions } from "../common/VideoCard";
import { MergeTagsModal } from "./MergeTagsModal";

export function TagsExplorerView({ projects, allVideos, actions, revision, onChanged, onNotify, onNavigate }: { projects: ProjectSummary[]; allVideos: VideoRecord[]; actions: VideoActions; revision: number; onChanged: () => Promise<void>; onNotify: (message: string) => void; onNavigate: (target: string) => void }) {
  const { t } = useI18n();
  const [scope, setScope] = useState("all");
  const [logic, setLogic] = useState<MatchMode>("AND");
  const [sort, setSort] = useState("updated");
  const [selected, setSelected] = useState<string[]>([]);
  const [tags, setTags] = useState<TagStat[]>([]);
  const [videos, setVideos] = useState<VideoRecord[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [loadedKey, setLoadedKey] = useState("");
  const [merging, setMerging] = useState(false);
  const [menu, setMenu] = useState<{ x: number; y: number; tag: string } | null>(null);
  const [editing, setEditing] = useState<{ tag: string; remove: boolean } | null>(null);
  const [name, setName] = useState("");
  const [saving, setSaving] = useState(false);
  const [modalError, setModalError] = useState<string | null>(null);
  const folders = useMemo(() => Array.from(new Set([...allVideos.map(video => video.sourceFolder), ...projects.flatMap(project => project.linkedFolders)].filter(Boolean))).sort(), [allVideos, projects]);
  const projectId = scope.startsWith("project:") ? scope.slice(8) : null;
  const folder = scope.startsWith("folder:") ? scope.slice(7) : null;
  const requestKey = JSON.stringify([scope, selected, logic, revision, reload]);
  useEffect(() => {
    let cancelled = false; setBusy(true); setError(null); setVideos([]);
    void (async () => {
      const cloud = await api.listTagsSummary(projectId, folder);
      if (cancelled) return;
      setTags(cloud);
      const existing = new Set(cloud.map(item => item.tag));
      const validSelection = selected.filter(tag => existing.has(tag));
      if (validSelection.length !== selected.length) { setSelected(validSelection); return; }
      const list = cloud.length ? await api.filterVideosByTags(validSelection, logic, projectId, folder) : [];
      if (!cancelled) { setVideos(list.filter(video => collectVideoTags(video).length > 0)); setLoadedKey(requestKey); }
    })().catch(failure => { if (!cancelled) setError(frontendErrorText(failure)); }).finally(() => { if (!cancelled) setBusy(false); });
    return () => { cancelled = true; };
  }, [projectId, folder, selected, logic, revision, reload, requestKey]);
  const ready = loadedKey === requestKey && !error;
  const sorted = useMemo(() => (ready && tags.length ? [...videos] : []).sort((a, b) => sort === "duration" ? (b.meta?.duration ?? 0) - (a.meta?.duration ?? 0) : sort === "filename" ? a.filename.localeCompare(b.filename) : b.updatedAt.localeCompare(a.updatedAt)), [videos, sort, ready, tags.length]);
  const changed = useCallback(async () => { await onChanged(); setReload(value => value + 1); }, [onChanged]);
  const saveTag = async () => {
    if (!editing || (!editing.remove && !name.trim())) return;
    setSaving(true); setModalError(null);
    try {
      if (editing.remove) await api.deleteTag(editing.tag); else await api.renameTag(editing.tag, name.trim());
      setSelected(previous => previous.filter(tag => tag !== editing.tag)); await changed(); onNotify(t(editing.remove ? "common.deleted" : "tags.renamed")); setEditing(null);
    } catch (e) { setModalError(errorText(e)); } finally { setSaving(false); }
  };
  return <section className="main-view"><header className="page-topbar"><div><h1><Tags size={19}/>{t("tags.title")}</h1><p>{t("tags.subtitle")}</p></div><div className="actions"><select className="scope-select" aria-label={t("tags.scope")} value={scope} onChange={event => { setScope(event.target.value); setSelected([]); }}><option value="all">{t("tags.scope")}</option>{projects.map(project => <option key={project.id} value={`project:${project.id}`}>{t("tags.project", { name: project.name })}</option>)}{folders.map(path => <option key={path} value={`folder:${path}`}>{t("tags.folder", { name: path })}</option>)}</select><div className="mode-tabs">{(["AND", "OR"] as const).map(mode => <button key={mode} className={`mode-tab ${logic === mode ? "active" : ""}`} onClick={() => setLogic(mode)}>{t(`tags.${mode.toLowerCase()}`)}</button>)}</div><button className="btn btn-sm btn-soft" disabled={tags.length < 2} onClick={() => setMerging(true)}><Merge size={14}/>{t("tags.merge")}</button></div></header>
    <div className="scroll-pane"><ErrorNotice error={error} onRetry={() => setReload(value => value + 1)}/><section className="card"><div className="card-hd"><h2 className="card-title">{t("tags.selected", { count: selected.length })}{busy && <Spinner size={14}/>}</h2><button className="btn btn-sm" disabled={!selected.length} onClick={() => setSelected([])}>{t("tags.clear")}</button></div><div className="tag-row tag-cloud">{tags.map(({ tag, count }) => <button className={`tag-pill ${selected.includes(tag) ? "selected" : ""}`} key={tag} onClick={() => setSelected(previous => previous.includes(tag) ? previous.filter(value => value !== tag) : [...previous, tag])} onContextMenu={event => { event.preventDefault(); setMenu({ x: event.clientX, y: event.clientY, tag }); }}>#{tag}<span className="tag-count mono">{count}</span></button>)}</div>{!tags.length && !busy && !error && <EmptyState compact icon={Tags} title={t("tags.emptyTitle")} description={t("tags.emptyGuide")}><button className="btn btn-primary btn-sm" onClick={() => onNavigate("library")}><Library size={14}/>{t("tags.gotoLibrary")}</button></EmptyState>}</section>
      <div className="browser-toolbar"><strong className="text-muted small">{t(selected.length ? "tags.results" : "tags.taggedVideos", { count: sorted.length })}</strong><div className="toolbar-spacer"/><label className="sort-select"><ArrowDownWideNarrow size={14}/><select aria-label={t("common.sort")} value={sort} onChange={event => setSort(event.target.value)}>{["updated", "duration", "filename"].map(key => <option key={key} value={key}>{t(`common.${key}`)}</option>)}</select></label></div>
      <div className={busy ? "is-loading" : ""} aria-busy={busy}>{ready && tags.length > 0 && <VideoCollection videos={sorted} actions={actions}/>} {!sorted.length && !busy && ready && tags.length > 0 && <EmptyState compact icon={Tags} title={t("tags.noResults")}/>}</div>
    </div>
    {menu && <ContextMenu x={menu.x} y={menu.y} onClose={() => setMenu(null)} items={[{ label: t("tags.rename"), icon: <Edit3 size={14}/>, onClick: () => { setEditing({ tag: menu.tag, remove: false }); setName(menu.tag); setModalError(null); } }, { label: t("common.delete"), icon: <Trash2 size={14}/>, danger: true, onClick: () => { setEditing({ tag: menu.tag, remove: true }); setModalError(null); } }]}/>}
    {merging && <MergeTagsModal tags={tags} initial={selected} onClose={() => setMerging(false)} onMerged={async count => { setSelected([]); await changed(); onNotify(t("tags.merged", { count })); }}/>}
    {editing && <Modal title={t(editing.remove ? "tags.deleteTitle" : "tags.rename", { name: editing.tag })} onClose={() => setEditing(null)} busy={saving} footer={<><button className="btn" disabled={saving} onClick={() => setEditing(null)}>{t("common.cancel")}</button><button className={`btn ${editing.remove ? "btn-danger" : "btn-primary"}`} disabled={saving || (!editing.remove && !name.trim())} onClick={() => void saveTag()}>{saving && <Spinner/>}{t(editing.remove ? "common.delete" : "common.save")}</button></>}><ErrorNotice error={modalError}/>{editing.remove ? <p className="text-muted">{t("tags.deleteHint")}</p> : <Field label={t("common.name")}><input autoFocus value={name} onChange={event => setName(event.target.value)} onKeyDown={event => { if (event.key === "Enter") void saveTag(); }}/></Field>}</Modal>}
  </section>;
}

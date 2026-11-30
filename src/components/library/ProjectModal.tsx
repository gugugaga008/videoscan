import { useState } from "react";
import { FolderPlus, X } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { ProjectInput, ProjectRecord, PromptPreset } from "../../types";
import { Modal } from "../common/Modal";
import { ErrorNotice, Field, Spinner, errorText } from "../common/UI";
import { presetLabel } from "../prompts/presetHelpers";

export function ProjectModal({ project, presets, onClose, onSaved }: { project?: ProjectRecord; presets: PromptPreset[]; onClose: () => void; onSaved: (project: ProjectRecord) => Promise<void> }) {
  const { t } = useI18n();
  const [draft, setDraft] = useState<ProjectInput>(project ?? { id: null, name: "", description: "", color: "#38bdf8", defaultPresetId: "general", linkedFolders: [] });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const patch = (next: Partial<ProjectInput>) => setDraft(previous => ({ ...previous, ...next }));
  const save = async () => {
    if (!draft.name.trim()) { setError(t("library.projectRequired")); return; }
    setBusy(true); setError(null);
    try { const saved = await api.upsertProject({ ...draft, name: draft.name.trim() }); await onSaved(saved); onClose(); }
    catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  return <Modal title={t(project ? "library.editProject" : "library.newProject")} onClose={onClose} busy={busy} footer={<><button className="btn" disabled={busy} onClick={onClose}>{t("common.cancel")}</button><button className="btn btn-primary" disabled={busy} onClick={() => void save()}>{busy && <Spinner/>}{t("common.save")}</button></>}>
    <ErrorNotice error={error}/>
    <div className="form-2"><Field label={t("library.projectName")}><input autoFocus maxLength={120} value={draft.name} onChange={event => patch({ name: event.target.value })}/></Field><Field label={t("library.projectColor")}><div className="color-picker-row"><input type="color" value={draft.color} onChange={event => patch({ color: event.target.value })}/>{["#38bdf8", "#a78bfa", "#f59e0b", "#10b981", "#f43f5e"].map(color => <button key={color} className={`color-swatch ${draft.color === color ? "active" : ""}`} style={{ background: color }} onClick={() => patch({ color })} aria-label={color}/>)}</div></Field></div>
    <Field label={t("library.projectDescription")}><textarea rows={2} value={draft.description} onChange={event => patch({ description: event.target.value })}/></Field>
    <Field label={t("library.defaultPreset")}><select value={draft.defaultPresetId} onChange={event => patch({ defaultPresetId: event.target.value })}>{presets.map(preset => <option key={preset.id} value={preset.id}>{presetLabel(preset, t)}</option>)}</select></Field>
    <div className="field"><span className="field-label">{t("library.linkedFolders")}</span>{draft.linkedFolders.map(folder => <div key={folder} className="linked-folder"><span className="mono truncate" title={folder}>{folder}</span><button className="icon-btn" title={t("common.delete")} onClick={() => patch({ linkedFolders: draft.linkedFolders.filter(path => path !== folder) })}><X size={14}/></button></div>)}<button className="btn btn-sm" onClick={() => { void api.pickFolder().then(folder => { if (folder && !draft.linkedFolders.includes(folder)) patch({ linkedFolders: [...draft.linkedFolders, folder] }); }).catch(e => setError(errorText(e))); }}><FolderPlus size={14}/>{t("library.addFolder")}</button></div>
  </Modal>;
}

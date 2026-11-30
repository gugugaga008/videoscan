import { useEffect, useRef, useState } from "react";
import { Check, Copy, Download, FileJson, Plus, Save, Sparkles, Trash2, Upload } from "lucide-react";
import { api, downloadText } from "../../api";
import { useI18n } from "../../i18n";
import type { AppSettings, ProjectSummary, PromptConfig, PromptPreset } from "../../types";
import { Modal } from "../common/Modal";
import { EmptyState, ErrorNotice, Field, Spinner, Toggle, errorText } from "../common/UI";
import { BUILTIN_IDS, isPromptPreset, presetDescription, presetLabel } from "./presetHelpers";

type Stage = "overview" | "detail" | "merge";
type PromptKey = "overviewSystemPrompt" | "overviewUserPrompt" | "detailSystemPrompt" | "detailUserPrompt" | "mergeSystemPrompt" | "mergeUserPrompt";
const variables: Record<Stage, string[]> = {
  overview: ["filename", "duration_str", "duration_sec", "sheet_count", "frame_count", "frame_index_table"],
  detail: ["filename", "duration_str", "overview_summary", "segment_label", "segment_start_str", "segment_end_str", "segment_start_sec", "segment_end_sec", "segment_reason", "detail_frame_table"],
  merge: ["filename", "duration_str", "overview_summary", "tags", "detail_findings"],
};
export function PromptStudioView({ settings, presets, projects, onSaveSettings, onPresets, onNotify }: { settings: AppSettings; presets: PromptPreset[]; projects: ProjectSummary[]; onSaveSettings: (settings: AppSettings) => Promise<void>; onPresets: (presets: PromptPreset[]) => void; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [draft, setDraft] = useState<PromptPreset | null>(() => presets.find(preset => preset.id === settings.prompts.activePresetId) ?? presets[0] ?? null);
  const [stage, setStage] = useState<Stage>("overview");
  const [baseline, setBaseline] = useState(() => JSON.stringify(presets.find(preset => preset.id === settings.prompts.activePresetId) ?? presets[0] ?? null));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [remove, setRemove] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const systemRef = useRef<HTMLTextAreaElement>(null), userRef = useRef<HTMLTextAreaElement>(null);
  const focusRef = useRef<"system" | "user">("user");
  const dirty = JSON.stringify(draft) !== baseline;
  const isBuiltin = !!draft && BUILTIN_IDS.has(draft.id);
  useEffect(() => { if (!draft && presets.length) { setDraft(presets[0]); setBaseline(JSON.stringify(presets[0])); } }, [presets, draft]);
  const select = (preset: PromptPreset) => { if (dirty) { onNotify(t("prompts.dirtyHint")); return; } setDraft({ ...preset }); setBaseline(JSON.stringify(preset)); setError(null); };
  const patch = (next: Partial<PromptPreset>) => setDraft(previous => previous ? { ...previous, ...next } : previous);
  const newPreset = (copy = false) => {
    if (dirty) { onNotify(t("prompts.dirtyHint")); return; }
    const base = draft ?? presets[0];
    const next: PromptPreset = { id: `custom-${crypto.randomUUID()}`, name: copy && base ? t("prompts.copyName", { name: presetLabel(base, t) }) : t("prompts.newName"), description: copy ? base?.description ?? "" : "", overviewSystemPrompt: base?.overviewSystemPrompt ?? "", overviewUserPrompt: base?.overviewUserPrompt ?? "", detailSystemPrompt: base?.detailSystemPrompt ?? "", detailUserPrompt: base?.detailUserPrompt ?? "", mergeSystemPrompt: base?.mergeSystemPrompt ?? "", mergeUserPrompt: base?.mergeUserPrompt ?? "" };
    setDraft(next); setBaseline(""); setError(null);
  };
  const save = async (apply = false) => {
    if (!draft || !isPromptPreset(draft)) { setError(t("prompts.invalid")); return; }
    setBusy(true); setError(null);
    try {
      let saved = draft;
      if (isBuiltin && dirty) saved = { ...draft, id: `custom-${crypto.randomUUID()}`, name: t("prompts.copyName", { name: presetLabel(draft, t) }) };
      if (!BUILTIN_IDS.has(saved.id)) { const nextPresets = await api.saveCustomPreset(saved); onPresets(nextPresets); }
      if (apply || settings.prompts.activePresetId === saved.id) {
        const prompts: PromptConfig = { activePresetId: saved.id, overviewSystemPrompt: saved.overviewSystemPrompt, overviewUserPrompt: saved.overviewUserPrompt, detailSystemPrompt: saved.detailSystemPrompt, detailUserPrompt: saved.detailUserPrompt, mergeSystemPrompt: saved.mergeSystemPrompt, mergeUserPrompt: saved.mergeUserPrompt, useLlmMerge: settings.modelRouting.useLlmMerge };
        await onSaveSettings({ ...settings, prompts });
      }
      setDraft(saved); setBaseline(JSON.stringify(saved)); onNotify(t(apply ? "prompts.applied" : "prompts.saved"));
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const importFile = async (source: File) => {
    setBusy(true); setError(null);
    try {
      const parsed: unknown = JSON.parse(await source.text());
      const values = Array.isArray(parsed) ? parsed : typeof parsed === "object" && parsed && "presets" in parsed ? (parsed as { presets: unknown }).presets : [parsed];
      if (!Array.isArray(values) || !values.length || !values.every(isPromptPreset)) throw new Error(t("prompts.invalid"));
      // Always import as custom presets, never overwrite immutable built-in IDs.
      let nextPresets = presets;
      let first: PromptPreset | null = null;
      for (const value of values) {
        const preset = { ...value, description: value.description || "", id: `custom-${crypto.randomUUID()}` };
        nextPresets = await api.saveCustomPreset(preset); first ??= preset;
      }
      onPresets(nextPresets); if (first) { setDraft(first); setBaseline(JSON.stringify(first)); }
      onNotify(t("prompts.imported", { count: values.length }));
    } catch (e) { setError(errorText(e)); const current = await api.getPromptPresets().catch(() => null); if (current) onPresets(current); } finally { setBusy(false); }
  };
  const insert = (variable: string) => {
    if (!draft) return;
    const kind = focusRef.current;
    const textarea = kind === "system" ? systemRef.current : userRef.current;
    const key = `${stage}${kind === "system" ? "System" : "User"}Prompt` as PromptKey;
    const text = draft[key]; const start = textarea?.selectionStart ?? text.length; const end = textarea?.selectionEnd ?? start;
    const token = `{{${variable}}}`; patch({ [key]: text.slice(0, start) + token + text.slice(end) });
    requestAnimationFrame(() => { textarea?.focus(); textarea?.setSelectionRange(start + token.length, start + token.length); });
  };
  const reset = () => { const current = presets.find(preset => preset.id === draft?.id); if (current) { setDraft({ ...current }); setBaseline(JSON.stringify(current)); } else { setDraft(presets[0] ?? null); setBaseline(JSON.stringify(presets[0] ?? null)); } };
  return <section className="main-view"><header className="page-topbar"><div><h1><Sparkles size={19}/>{t("prompts.title")}</h1><p>{t("prompts.subtitle")}</p></div><div className="actions"><input type="file" ref={file} className="sr-only" accept="application/json,.json" onChange={event => { const source = event.target.files?.[0]; if (source) void importFile(source); event.target.value = ""; }}/><button className="btn btn-sm" disabled={busy} onClick={() => file.current?.click()}><Upload size={13}/>{t("prompts.import")}</button><button className="btn btn-sm" disabled={!draft} onClick={() => draft && downloadText(`${draft.id}.json`, JSON.stringify({ version: 1, presets: [draft] }, null, 2))}><Download size={13}/>{t("prompts.export")}</button><button className="btn btn-primary btn-sm" disabled={busy || !draft || !dirty} onClick={() => void save()}>{busy ? <Spinner size={13}/> : <Save size={13}/>} {t("prompts.save")}</button></div></header><div className="scroll-pane"><ErrorNotice error={error}/>
    <div className="preset-toolbar"><span className="text-muted small">{t("common.videos", { count: projects.reduce((sum, project) => sum + project.videoCount, 0) })}</span><div className="actions"><button className="btn btn-sm" disabled={busy} onClick={() => newPreset()}><Plus size={13}/>{t("prompts.new")}</button><button className="btn btn-sm" disabled={busy || !draft} onClick={() => newPreset(true)}><Copy size={13}/>{t("prompts.duplicate")}</button><button className="btn btn-sm btn-danger" disabled={busy || !draft || isBuiltin || !presets.some(preset => preset.id === draft.id)} onClick={() => setRemove(true)}><Trash2 size={13}/>{t("common.delete")}</button></div></div>
    <div className="preset-grid">{presets.map(preset => <button key={preset.id} className={`preset-card ${draft?.id === preset.id ? "active" : ""}`} onClick={() => select(preset)}><div className="preset-card-title"><span>{presetLabel(preset, t)}</span>{settings.prompts.activePresetId === preset.id && <Check size={16}/>}</div><p>{presetDescription(preset, t)}</p><div className="preset-badges"><span className={`badge badge-${BUILTIN_IDS.has(preset.id) ? "info" : "active"}`}>{t(BUILTIN_IDS.has(preset.id) ? "prompts.builtin" : "prompts.custom")}</span>{projects.some(project => project.defaultPresetId === preset.id) && <span className="small text-dim">{t("prompts.bound", { count: projects.filter(project => project.defaultPresetId === preset.id).length })}</span>}</div></button>)}</div>
    {draft ? <><section className="card"><div className="card-hd"><div className="mode-tabs">{(["overview", "detail", "merge"] as const).map((key, index) => <button key={key} className={`mode-tab ${stage === key ? "active" : ""}`} onClick={() => setStage(key)}><span className="step-number">{index + 1}</span>{t(`prompts.${key}`)}</button>)}</div><div className="actions">{dirty && <span className="badge badge-warn">{t("common.unsaved")}</span>}<button className="btn btn-sm" disabled={!dirty || busy} onClick={reset}>{t("common.reset")}</button><button className="btn btn-sm btn-soft" disabled={busy || (!dirty && settings.prompts.activePresetId === draft.id)} onClick={() => void save(true)}>{t(settings.prompts.activePresetId === draft.id && !dirty ? "prompts.default" : "prompts.apply")}</button></div></div>
      <div className="form-2 prompt-metadata"><Field label={t("prompts.name")}><input value={draft.name} onChange={event => patch({ name: event.target.value })}/></Field><Field label={t("prompts.description")}><input value={draft.description} onChange={event => patch({ description: event.target.value })}/></Field></div>
      {isBuiltin && <p className="info-callout small">{t("prompts.builtinHint")}</p>}
      <Field label={t("prompts.system")}><textarea className="prompt-editor system-editor mono" ref={systemRef} rows={5} value={draft[`${stage}SystemPrompt`]} spellCheck={false} onFocus={() => { focusRef.current = "system"; }} onChange={event => patch({ [`${stage}SystemPrompt`]: event.target.value })}/></Field>
      <div className="prompt-variable-bar"><span className="small text-dim" title={t("prompts.insertHint")}>{t("prompts.variables")}</span><div className="tag-row">{variables[stage].map(variable => <button className="tag-pill variable-chip mono" key={variable} onMouseDown={event => event.preventDefault()} onClick={() => insert(variable)}>{`{{${variable}}}`}</button>)}</div></div>
      <Field label={t("prompts.user")}><textarea className="prompt-editor mono" ref={userRef} rows={15} value={draft[`${stage}UserPrompt`]} spellCheck={false} onFocus={() => { focusRef.current = "user"; }} onChange={event => patch({ [`${stage}UserPrompt`]: event.target.value })}/></Field>
      {stage === "merge" && <Toggle label={t("prompts.mergeLlm")} hint={t("prompts.mergeHint")} checked={settings.modelRouting.useLlmMerge} disabled={busy} onChange={value => { void onSaveSettings({ ...settings, prompts: { ...settings.prompts, useLlmMerge: value }, modelRouting: { ...settings.modelRouting, useLlmMerge: value } }).catch(e => setError(errorText(e))); }}/>}
    </section></> : <EmptyState icon={FileJson} title={t("prompts.empty")}/>}
    </div>
    {remove && draft && <Modal title={t("prompts.deleteTitle", { name: presetLabel(draft, t) })} onClose={() => setRemove(false)} busy={busy} footer={<><button className="btn" disabled={busy} onClick={() => setRemove(false)}>{t("common.cancel")}</button><button className="btn btn-danger" disabled={busy} onClick={() => { setBusy(true); setError(null); void api.deleteCustomPreset(draft.id).then(next => { onPresets(next); setDraft(next[0] ?? null); setBaseline(JSON.stringify(next[0] ?? null)); setRemove(false); }).catch(e => setError(errorText(e))).finally(() => setBusy(false)); }}>{busy && <Spinner/>}{t("common.delete")}</button></>}><p className="text-muted">{t("prompts.deleteHint")}</p><ErrorNotice error={error}/></Modal>}
  </section>;
}

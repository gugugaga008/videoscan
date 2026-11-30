import { useState } from "react";
import { Check, Edit3, Eye, EyeOff, Plug, Plus, RefreshCw, Trash2, X } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { PROVIDER_PRESETS, type ProviderConfig } from "../../types";
import { Modal } from "../common/Modal";
import { EmptyState, ErrorNotice, Field, Section, Spinner, Toggle, errorText } from "../common/UI";

export function providerFromTemplate(id: string): ProviderConfig {
  const template = PROVIDER_PRESETS.find(preset => preset.id === id) ?? PROVIDER_PRESETS[0];
  return { id: `provider-${crypto.randomUUID()}`, name: template.name, baseUrl: template.baseUrl, apiKey: "", models: template.defaultModel ? [template.defaultModel] : [], pricePerMillionRmb: 0, timeoutSec: 180, enabled: true, lastLatencyMs: null, headers: {} };
}
export function ProviderEditor({ provider, onClose, onSaved }: { provider?: ProviderConfig; onClose: () => void; onSaved: (provider: ProviderConfig) => Promise<void> }) {
  const { t } = useI18n();
  const [template, setTemplate] = useState("dashscope");
  const [draft, setDraft] = useState<ProviderConfig>(provider ?? providerFromTemplate("dashscope"));
  const [headers, setHeaders] = useState(JSON.stringify(provider?.headers ?? {}, null, 2));
  const [showKey, setShowKey] = useState(false);
  const [newModel, setNewModel] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [test, setTest] = useState<string | null>(null);
  const [testModel, setTestModel] = useState(provider?.models[0] ?? draft.models[0] ?? "");
  const patch = (value: Partial<ProviderConfig>) => { setDraft(previous => ({ ...previous, ...value })); setTest(null); };
  const getDraft = (): ProviderConfig => {
    let parsed: unknown;
    try { parsed = JSON.parse(headers); } catch { throw new Error(t("provider.invalidHeaders")); }
    if (!parsed || Array.isArray(parsed) || typeof parsed !== "object" || Object.values(parsed).some(value => typeof value !== "string")) throw new Error(t("provider.invalidHeaders"));
    return { ...draft, name: draft.name.trim(), baseUrl: draft.baseUrl.trim().replace(/\/$/, ""), headers: parsed as Record<string, string> };
  };
  const run = async (action: "save" | "fetch" | "test") => {
    setBusy(action); setError(null);
    try {
      const current = getDraft();
      if (!current.name || !/^https?:\/\//i.test(current.baseUrl) || (action !== "fetch" && !current.models.length)) throw new Error(t("provider.invalid"));
      if (action === "save") { const saved = await api.upsertProvider(current); await onSaved(saved); onClose(); }
      else if (action === "fetch") { const models = await api.fetchProviderModels(current); patch({ models: Array.from(new Set([...current.models, ...models])) }); setTestModel(previous => previous || models[0] || ""); }
      else { const result = await api.testProviderConnection(current, testModel || null); setTest(t(result.ok ? "provider.testSuccess" : "provider.testFailed", { latency: result.latencyMs, message: result.message })); }
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const addModel = () => { const model = newModel.trim(); if (model && !draft.models.includes(model)) { patch({ models: [...draft.models, model] }); if (!testModel) setTestModel(model); } setNewModel(""); };
  return <Modal wide title={t(provider ? "provider.edit" : "provider.add")} onClose={onClose} busy={!!busy} footer={<><button className="btn" disabled={!!busy} onClick={onClose}>{t("common.cancel")}</button><button className="btn btn-primary" disabled={!!busy} onClick={() => void run("save")}>{busy === "save" && <Spinner/>}{t("common.save")}</button></>}><ErrorNotice error={error}/>
    {!provider && <Field label={t("provider.template")}><select value={template} onChange={event => { setTemplate(event.target.value); const next = providerFromTemplate(event.target.value); setDraft(next); setHeaders("{}"); setTestModel(next.models[0] ?? ""); }}>{PROVIDER_PRESETS.map(preset => <option key={preset.id} value={preset.id}>{preset.id === "custom" ? t("provider.custom") : preset.name}</option>)}</select><small className="field-hint">{t(PROVIDER_PRESETS.find(preset => preset.id === template)?.hint ?? "provider.customHint")}</small></Field>}
    <div className="form-2"><Field label={t("provider.name")}><input value={draft.name} onChange={event => patch({ name: event.target.value })}/></Field><Field label={t("provider.price")}><input type="number" min={0} step={.1} value={draft.pricePerMillionRmb} onChange={event => patch({ pricePerMillionRmb: Number(event.target.value) })}/></Field></div>
    <Field label={t("provider.url")}><input className="mono" type="url" value={draft.baseUrl} onChange={event => patch({ baseUrl: event.target.value })}/></Field><Field label={t("provider.key")} hint={t("provider.keyHint")}><div className="input-with-button"><input type={showKey ? "text" : "password"} autoComplete="off" value={draft.apiKey} onChange={event => patch({ apiKey: event.target.value })}/><button className="icon-btn" onClick={() => setShowKey(value => !value)} aria-label={t(showKey ? "provider.hideKey" : "provider.showKey")}>{showKey ? <EyeOff size={16}/> : <Eye size={16}/>}</button></div></Field>
    <div className="field"><div className="row-between"><span className="field-label">{t("provider.models")}</span><button className="btn btn-sm btn-soft" disabled={!!busy} onClick={() => void run("fetch")}>{busy === "fetch" ? <Spinner size={13}/> : <RefreshCw size={13}/>} {t("provider.fetchModels")}</button></div><div className="tag-row">{draft.models.map(model => <span className="tag-pill selected mono" key={model}>{model}<button className="chip-remove" aria-label={t("provider.removeModel", { model })} onClick={() => { patch({ models: draft.models.filter(item => item !== model) }); if (testModel === model) setTestModel(draft.models.find(item => item !== model) ?? ""); }}><X size={12}/></button></span>)}</div><div className="input-with-button"><input className="mono" placeholder={t("provider.newModel")} value={newModel} onChange={event => setNewModel(event.target.value)} onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); addModel(); } }}/><button className="btn btn-sm" onClick={addModel} disabled={!newModel.trim()}><Plus size={13}/>{t("common.add")}</button></div></div>
    <div className="form-2"><Field label={t("provider.timeout")}><input type="number" min={10} max={3600} value={draft.timeoutSec} onChange={event => patch({ timeoutSec: Number(event.target.value) })}/></Field><Field label={t("provider.testModel")}><select value={testModel} onChange={event => setTestModel(event.target.value)}>{!draft.models.length && <option value="">{t("provider.noModels")}</option>}{draft.models.map(model => <option value={model} key={model}>{model}</option>)}</select></Field></div>
    <Field label={t("provider.headers")}><textarea className="mono" rows={3} value={headers} onChange={event => setHeaders(event.target.value)} spellCheck={false}/></Field><Toggle label={t("common.enabled")} checked={draft.enabled} onChange={enabled => patch({ enabled })}/>
    <div className="row-between"><span className="small text-muted" role="status">{test}</span><button className="btn btn-soft" disabled={!!busy || !draft.models.length} onClick={() => void run("test")}>{busy === "test" ? <Spinner/> : <Plug size={14}/>} {t("provider.test")}</button></div>
  </Modal>;
}
export function ProvidersSettings({ providers, onRefresh, onNotify }: { providers: ProviderConfig[]; onRefresh: () => Promise<void>; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [editing, setEditing] = useState<ProviderConfig | "new" | null>(null);
  const [removing, setRemoving] = useState<ProviderConfig | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const test = async (provider: ProviderConfig) => {
    setBusy(provider.id); setError(null);
    try { const result = await api.testProviderConnection(provider, provider.models[0]); onNotify(t(result.ok ? "provider.testSuccess" : "provider.testFailed", { latency: result.latencyMs, message: result.message })); await onRefresh(); }
    catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  return <><Section title={t("provider.title")} description={t("provider.subtitle")} actions={<button className="btn btn-primary btn-sm" onClick={() => setEditing("new")}><Plus size={14}/>{t("provider.add")}</button>}><ErrorNotice error={error}/>{providers.map(provider => <div className="provider-card" key={provider.id}><div className="card-hd"><div className="provider-heading"><div className="provider-icon"><Plug size={18}/></div><strong>{provider.name}</strong><span className={`badge badge-${provider.enabled ? "success" : "muted"}`}>{t(provider.enabled ? "common.enabled" : "common.disabled")}</span>{provider.lastLatencyMs !== null && <span className="badge badge-info"><Check size={11}/>{t("provider.latency", { latency: provider.lastLatencyMs })}</span>}</div><div className="actions"><button className="btn btn-sm btn-soft" disabled={!!busy || !provider.models.length} onClick={() => void test(provider)}>{busy === provider.id ? <Spinner size={13}/> : <Plug size={13}/>} {t("provider.test")}</button><button className="icon-btn" title={t("common.edit")} onClick={() => setEditing(provider)}><Edit3 size={15}/></button><button className="icon-btn danger-text" title={t("common.delete")} onClick={() => setRemoving(provider)}><Trash2 size={15}/></button></div></div><div className="provider-url mono">{provider.baseUrl}</div><div className="provider-models tag-row">{provider.models.map(model => <span className="tag-pill mono" key={model}>{model}</span>)}{!provider.models.length && <span className="text-dim small">{t("provider.noModels")}</span>}</div><div className="provider-price small text-dim">{t("provider.price")} · ¥{provider.pricePerMillionRmb}</div></div>)}{!providers.length && <EmptyState compact icon={Plug} title={t("provider.empty")} description={t("provider.emptyHint")}/>}</Section>
    {editing && <ProviderEditor provider={editing === "new" ? undefined : editing} onClose={() => setEditing(null)} onSaved={async () => { await onRefresh(); onNotify(t("provider.saved")); }}/>}
    {removing && <Modal title={t("provider.deleteTitle", { name: removing.name })} onClose={() => setRemoving(null)} busy={!!busy} footer={<><button className="btn" disabled={!!busy} onClick={() => setRemoving(null)}>{t("common.cancel")}</button><button className="btn btn-danger" disabled={!!busy} onClick={() => { setBusy(removing.id); void api.deleteProvider(removing.id).then(async () => { await onRefresh(); setRemoving(null); onNotify(t("common.deleted")); }).catch(e => setError(errorText(e))).finally(() => setBusy(null)); }}>{busy && <Spinner/>}{t("common.delete")}</button></>}><p className="text-muted">{t("provider.deleteHint")}</p><ErrorNotice error={error}/></Modal>}
  </>;
}

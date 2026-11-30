import { ArrowRight, BrainCircuit, CircleDollarSign } from "lucide-react";
import { useI18n } from "../../i18n";
import type { ModelRoutingConfig, ProviderConfig, StageModelRoute } from "../../types";
import { Field, Section, Toggle } from "../common/UI";

export function RoutingSettings({ value, providers, onChange, onManage,stages,title,description }: { value: ModelRoutingConfig; providers: ProviderConfig[]; onChange: (value: ModelRoutingConfig) => void; onManage: () => void;stages?:Array<"overview"|"detail"|"merge"|"ask">;title?:string;description?:string }) {
  const { t } = useI18n();
  const enabled = providers.filter(provider => provider.enabled);
  const patch = (stage: "overview" | "detail" | "merge" | "ask", next: Partial<StageModelRoute>) => onChange({ ...value, [stage]: { ...value[stage], ...next } });
  return <><Section title={title??t("routing.title")} description={description??t("routing.subtitle")} actions={<button className="btn btn-sm btn-soft" onClick={onManage}>{t("routing.manage")}<ArrowRight size={13}/></button>}>
    {!enabled.length && <div className="info-callout"><BrainCircuit size={17}/>{t("routing.missing")}</div>}
    {(stages??["overview", "detail", "merge", "ask"] as const).map((stage, index) => {
      const route = value[stage]; const provider = enabled.find(item => item.id === route.providerId);
      const free = stage === "merge" && !value.useLlmMerge;
      return <section key={stage} className={`route-card ${free ? "free-route" : ""}`}><div className="route-heading"><span className={`route-number route-${stage}`}>{index + 1}</span><div><h3>{t(`routing.${stage}`)}</h3><p>{t(`routing.${stage}Hint`)}</p></div>{stage === "merge" && <Toggle label={t("routing.useLlm")} checked={value.useLlmMerge} onChange={useLlmMerge => onChange({ ...value, useLlmMerge })}/>}</div>
        {free ? <div className="free-merge-label"><CircleDollarSign size={18}/>{t("routing.freeMerge")}</div> : <><div className="form-3"><Field label={t("routing.provider")}><select value={provider ? route.providerId : ""} onChange={event => { const target = enabled.find(item => item.id === event.target.value); patch(stage, { providerId: event.target.value, model: target?.models[0] ?? "" }); }}><option value="">{t("common.choose")}</option>{enabled.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></Field><Field label={t("routing.model")}><select value={route.model} disabled={!provider} onChange={event => patch(stage, { model: event.target.value })}>{!provider?.models.includes(route.model) && <option value={route.model}>{route.model || t("common.choose")}</option>}{provider?.models.map(model => <option key={model} value={model}>{model}</option>)}</select></Field><Field label={t("routing.imageDetail")}><select value={route.imageDetail} onChange={event => patch(stage, { imageDetail: event.target.value })}>{(stage === "merge" ? ["text", "auto", "high", "low"] : ["high", "auto", "low"]).map(detail => <option key={detail} value={detail}>{t(`routing.${detail}`)}</option>)}</select></Field></div><div className="form-2 route-advanced"><Field label={t("routing.temperature")}><input type="number" step={.1} min={0} max={2} value={route.temperature} onChange={event => patch(stage, { temperature: Number(event.target.value) })}/></Field><Field label={t("routing.maxTokens")}><input type="number" step={256} min={128} max={131072} value={route.maxTokens} onChange={event => patch(stage, { maxTokens: Number(event.target.value) })}/></Field></div>{provider && !provider.models.includes(route.model) && <p className="warning-text small">{t("routing.invalidModel")}</p>}</>}
      </section>;
    })}
    <div className="info-callout"><CircleDollarSign size={17}/>{t("routing.tip")}</div>
  </Section></>;
}

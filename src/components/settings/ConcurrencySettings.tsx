import { Cpu, Gauge, Network, ShieldCheck } from "lucide-react";
import { useI18n } from "../../i18n";
import type { AppSettings, ConcurrencySettings as Config } from "../../types";
import { Field, Section, Toggle } from "../common/UI";

export function ConcurrencySettings({ settings, onChange }: { settings: AppSettings; onChange: (settings: AppSettings) => void }) {
  const { t } = useI18n();
  const value = settings.concurrency;
  const patch = (next: Partial<Config>) => onChange({ ...settings, concurrency: { ...value, ...next }, ...(next.autoRunDetailPass !== undefined ? { autoRunDetailPass: next.autoRunDetailPass } : {}) });
  const cooldown = value.requestCooldownMs ?? 500;
  const jitter = value.requestJitterMs ?? 500;
  const pacerOff = cooldown === 0 && jitter === 0;
  return <Section title={t("concurrency.title")} description={t("concurrency.subtitle")}>
    <div className="worker-control-grid">{[{ key: "maxExtractWorkers", label: "extract", max: 6, icon: Cpu }, { key: "maxVlmWorkers", label: "vlm", max: 10, icon: Network }].map(({ key, label, max, icon: Icon }) => <div className="worker-control" key={key}><div className="row-between"><span><Icon size={19}/>{t(`concurrency.${label}`)}</span><strong className="mono">{value[key as "maxExtractWorkers" | "maxVlmWorkers"]}</strong></div><input type="range" min={1} max={max} step={1} aria-label={t(`concurrency.${label}`)} value={value[key as "maxExtractWorkers" | "maxVlmWorkers"]} onChange={event => patch({ [key]: Number(event.target.value) })}/><div className="range-labels mono"><span>1</span><span>{max}</span></div><small>{t(`concurrency.${label}Hint`)}</small></div>)}</div>
    <div className="form-3">
      <Field label={t("concurrency.timeout")} hint={t("concurrency.timeoutHint")}><input type="number" min={10} max={3600} step={10} value={settings.overviewModel.timeoutSec} onChange={event => onChange({ ...settings, overviewModel: { ...settings.overviewModel, timeoutSec: Number(event.target.value) }, detailModel: { ...settings.detailModel, timeoutSec: Number(event.target.value) } })}/></Field>
      <Field label={t("concurrency.retries")}><input type="number" min={0} max={5} value={value.maxRetries} onChange={event => patch({ maxRetries: Number(event.target.value) })}/></Field>
      <Field label={t("concurrency.delay")}><input type="number" min={100} max={60000} step={100} value={value.retryBaseDelayMs} onChange={event => patch({ retryBaseDelayMs: Number(event.target.value) })}/></Field>
    </div>
    <div className="pacer-block">
      <div className="pacer-heading"><Gauge size={16}/><div><h4>{t("concurrency.pacerTitle")}</h4><p className="small text-muted">{t("concurrency.pacerHint")}</p></div></div>
      <div className="form-2">
        <Field label={t("concurrency.cooldown")} hint={t("concurrency.cooldownHint")}><input type="number" min={0} max={60000} step={100} value={cooldown} onChange={event => patch({ requestCooldownMs: Number(event.target.value) })}/></Field>
        <Field label={t("concurrency.jitter")} hint={t("concurrency.jitterHint")}><input type="number" min={0} max={60000} step={100} value={jitter} onChange={event => patch({ requestJitterMs: Number(event.target.value) })}/></Field>
      </div>
      <div className={`pacer-preview ${pacerOff ? "" : "active"}`} role="status">
        {pacerOff
          ? t("concurrency.pacerOff")
          : t("concurrency.pacerPreview", { min: (cooldown / 1000).toFixed(cooldown % 1000 === 0 ? 1 : 2), max: ((cooldown + jitter) / 1000).toFixed((cooldown + jitter) % 1000 === 0 ? 1 : 2) })}
      </div>
    </div>
    <Toggle label={t("concurrency.autoDetail")} checked={value.autoRunDetailPass} onChange={autoRunDetailPass => patch({ autoRunDetailPass })}/>
    <div className="info-callout"><ShieldCheck size={18}/>{t("concurrency.retryHint")}</div>
  </Section>;
}

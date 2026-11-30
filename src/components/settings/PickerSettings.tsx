import { useState } from "react";
import { Calculator, Film, Grid3X3, ScanLine } from "lucide-react";
import { useI18n } from "../../i18n";
import type { AppSettings, DetailExtractionConfig, PickerConfig, ProviderConfig } from "../../types";
import { Field, Section, Toggle } from "../common/UI";
import { estimateAnalysis } from "./estimate";

export function PickerSettings({ settings, providers, onChange }: { settings: AppSettings; providers: ProviderConfig[]; onChange: (settings: AppSettings) => void }) {
  const { t } = useI18n();
  const [minutes, setMinutes] = useState(10);
  const picker = settings.picker, detail = settings.detailExtraction;
  const patch = (next: Partial<PickerConfig>) => onChange({ ...settings, picker: { ...picker, ...next } });
  const patchDetail = (next: Partial<DetailExtractionConfig>) => onChange({ ...settings, detailExtraction: { ...detail, ...next } });
  const estimate = estimateAnalysis(minutes * 60, settings, providers);
  const pickerFields: { key: Exclude<keyof PickerConfig, "mode" | "dedupEnabled">; min: number; max: number; step?: number }[] = [
    { key: "customBudget", min: 1, max: 100000 }, { key: "maxBudgetCap", min: 0, max: 100000 },
    { key: "sampleFps", min: .1, max: 60, step: .1 }, { key: "maxSamples", min: 1, max: 1000000 },
    { key: "binSec", min: 0, max: 3600, step: .1 }, { key: "settleS", min: 0, max: 30, step: .1 },
    { key: "settleRatio", min: 0, max: 1, step: .01 }, { key: "oversample", min: 1, max: 10, step: .1 },
    { key: "dedupThreshold", min: 0, max: 1, step: .001 }, { key: "maxShare", min: .01, max: 1, step: .01 },
    { key: "minSharpness", min: 0, max: 10000, step: .1 }, { key: "minLuma", min: 0, max: 255 },
    { key: "maxLuma", min: 0, max: 255 }, { key: "minContrast", min: 0, max: 255, step: .1 },
    { key: "sheetCols", min: 1, max: 5 }, { key: "sheetRows", min: 1, max: 6 },
    { key: "sheetCellWidth", min: 120, max: 2048, step: 10 }, { key: "sheetQuality", min: 10, max: 100 },
  ];
  const detailFields: { key: Exclude<keyof DetailExtractionConfig, "sendMode">; label: string; min: number; max: number; step?: number }[] = [
    { key: "paddingSec", label: "paddingSec", min: 0, max: 30, step: .1 }, { key: "targetFps", label: "targetFps", min: .1, max: 30, step: .1 },
    { key: "minFramesPerSegment", label: "minFrames", min: 1, max: 100 }, { key: "maxFramesPerSegment", label: "maxFrames", min: 1, max: 100 },
    { key: "maxSegments", label: "maxSegments", min: 1, max: 30 }, { key: "detailSheetCellWidth", label: "detailCellWidth", min: 120, max: 2048, step: 10 },
    { key: "detailSheetCols", label: "detailCols", min: 1, max: 6 }, { key: "detailJpegQuality", label: "detailQuality", min: 10, max: 100 },
    { key: "individualMaxWidth", label: "individualWidth", min: 240, max: 7680, step: 10 },
  ];
  return <><Section title={t("picker.estimator")} description={t("picker.estimatorHint")} className="estimator-card"><div className="estimator-slider"><span><Calculator size={16}/>{t("picker.duration")}</span><strong className="accent-text">{t("common.minutes", { count: minutes })}</strong><input aria-label={t("picker.duration")} type="range" min={1} max={60} value={minutes} onChange={event => setMinutes(Number(event.target.value))}/></div><div className="estimate-grid">{[{ key: "frames", value: estimate.frames, icon: Film }, { key: "sheets", value: estimate.sheets, icon: Grid3X3 }, { key: "tokens", value: estimate.tokens.toLocaleString(), icon: ScanLine }, { key: "cost", value: `¥${estimate.cost.toFixed(3)}`, icon: Calculator }].map(({ key, value, icon: Icon }) => <div className="estimate-stat" key={key}><span><Icon size={14}/>{t(`picker.${key}`)}</span><strong className="mono">{value}</strong></div>)}</div><p className="small text-dim">{t("picker.estSegments", { count: estimate.detailSegments })}</p></Section>
    <Section title={t("picker.title")} description={t("picker.subtitle")}><div className="form-3"><Field label={t("picker.mode")}><select value={picker.mode} onChange={event => patch({ mode: event.target.value })}>{["economy", "precise", "custom"].map(mode => <option value={mode} key={mode}>{t(`picker.${mode}`)}</option>)}</select></Field>{pickerFields.map(({ key, min, max, step = 1 }) => <Field label={t(`picker.${key}`)} key={key}><input type="number" min={min} max={max} step={step} disabled={key === "customBudget" && picker.mode !== "custom"} value={picker[key] ?? ""} onChange={event => patch({ [key]: event.target.value === "" && (key === "sheetQuality" || key === "customBudget") ? null : Number(event.target.value) })}/></Field>)}<Field label={t("picker.maxSheets")}><input type="number" min={0} max={100} value={settings.maxOverviewSheetsPerCall} onChange={event => onChange({ ...settings, maxOverviewSheetsPerCall: Number(event.target.value) })}/></Field></div><Toggle label={t("picker.dedupEnabled")} checked={picker.dedupEnabled} onChange={dedupEnabled => patch({ dedupEnabled })}/></Section>
    <Section title={t("picker.detailTitle")}><div className="form-3"><Field label={t("picker.sendMode")}><select value={detail.sendMode} onChange={event => patchDetail({ sendMode: event.target.value })}><option value="sheet">{t("picker.sheet")}</option><option value="individual">{t("picker.individual")}</option></select></Field>{detailFields.map(({ key, label, min, max, step = 1 }) => <Field label={t(`picker.${label}`)} key={key}><input type="number" min={min} max={max} step={step} value={detail[key]} onChange={event => patchDetail({ [key]: Number(event.target.value) })}/></Field>)}</div></Section></>;
}

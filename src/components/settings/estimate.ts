import type { AppSettings, ProviderConfig } from "../../types";

export interface CostEstimate { frames: number; sheets: number; detailSegments: number; tokens: number; cost: number; seconds: number }
// This is explicitly an estimate, not reported model usage. Model-specific image pricing varies.
export function estimateAnalysis(durationSec: number, settings: AppSettings, providers: ProviderConfig[]): CostEstimate {
  const picker = settings.picker;
  const requested = picker.mode === "custom" ? picker.customBudget ?? 25 : Math.ceil(durationSec * (picker.mode === "precise" ? 2 : 1));
  const frames = Math.max(1, Math.min(requested, picker.maxBudgetCap > 0 ? picker.maxBudgetCap : requested));
  const sheets = Math.ceil(frames / Math.max(1, picker.sheetCols * picker.sheetRows));
  const details = settings.concurrency.autoRunDetailPass ? Math.min(settings.detailExtraction.maxSegments, Math.max(1, Math.ceil(durationSec / 180))) : 0;
  const overviewTokens = sheets * (settings.modelRouting.overview.imageDetail === "low" ? 400 : 1400) + 2200;
  const detailImages = settings.detailExtraction.sendMode === "individual" ? settings.detailExtraction.maxFramesPerSegment : Math.ceil(settings.detailExtraction.maxFramesPerSegment / Math.max(1, settings.detailExtraction.detailSheetCols * 4));
  const detailTokens = details * (detailImages * 1400 + 1800);
  const mergeTokens = details > 0 && settings.modelRouting.useLlmMerge ? 2400 + details * 800 : 0;
  const price = (stage: "overview" | "detail" | "merge") => providers.find(provider => provider.id === settings.modelRouting[stage].providerId)?.pricePerMillionRmb ?? 0;
  return { frames, sheets, detailSegments: details, tokens: overviewTokens + detailTokens + mergeTokens, cost: (overviewTokens * price("overview") + detailTokens * price("detail") + mergeTokens * price("merge")) / 1e6, seconds: Math.ceil(durationSec * .05 + sheets * 5 + details * 8 + (mergeTokens ? 4 : 0)) };
}

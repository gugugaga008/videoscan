export interface VideoMeta {
  width: number;
  height: number;
  fps: number;
  duration: number;
  codec: string;
  sizeMb: number;
}

export interface PickerConfig {
  mode: "economy" | "precise" | "custom" | string;
  customBudget: number | null;
  maxBudgetCap: number;
  sampleFps: number;
  maxSamples: number;
  binSec: number;
  settleS: number;
  settleRatio: number;
  oversample: number;
  dedupEnabled: boolean;
  dedupThreshold: number;
  maxShare: number;
  minSharpness: number;
  minLuma: number;
  maxLuma: number;
  minContrast: number;
  sheetCols: number;
  sheetRows: number;
  sheetCellWidth: number;
  sheetQuality: number | null;
}

export interface DetailExtractionConfig {
  paddingSec: number;
  targetFps: number;
  minFramesPerSegment: number;
  maxFramesPerSegment: number;
  maxSegments: number;
  sendMode: "sheet" | "individual" | string;
  detailSheetCellWidth: number;
  detailSheetCols: number;
  detailJpegQuality: number;
  individualMaxWidth: number;
}

export interface ModelEndpoint {
  providerName: string;
  baseUrl: string;
  apiKey: string;
  model: string;
  imageDetail: "auto" | "low" | "high" | string;
  temperature: number;
  maxTokens: number;
  timeoutSec: number;
}

export interface PromptConfig {
  activePresetId: string;
  overviewSystemPrompt: string;
  overviewUserPrompt: string;
  detailSystemPrompt: string;
  detailUserPrompt: string;
  mergeSystemPrompt: string;
  mergeUserPrompt: string;
  useLlmMerge: boolean;
}

export interface PromptPreset {
  id: string;
  name: string;
  description: string;
  overviewSystemPrompt: string;
  overviewUserPrompt: string;
  detailSystemPrompt: string;
  detailUserPrompt: string;
  mergeSystemPrompt: string;
  mergeUserPrompt: string;
}

export interface AppSettings {
  workspaceDir: string;
  ffmpegPath: string;
  ffprobePath: string;
  overviewModel: ModelEndpoint;
  useSeparateDetailModel: boolean;
  detailModel: ModelEndpoint;
  picker: PickerConfig;
  detailExtraction: DetailExtractionConfig;
  prompts: PromptConfig;
  autoRunDetailPass: boolean;
  maxOverviewSheetsPerCall: number;
}

export interface FrameQuality {
  sharpness: number;
  luma: number;
  contrast: number;
  entropy: number;
}

export interface BinInfo {
  idx: number;
  t0: number;
  t1: number;
  kind: "hot" | "normal" | "cold" | string;
  score: number;
  quota: number;
}

export interface FrameItem {
  index: number;
  timestamp: number;
  timecode: string;
  path: string;
  filename: string;
  score: number;
  binScore: number;
  kind: string;
  quality: FrameQuality;
  note: string;
}

export interface ExtractionResult {
  outputDir: string;
  budget: number;
  mode: string;
  sampleFps: number;
  binSec: number;
  bins: BinInfo[];
  frames: FrameItem[];
  contactSheets: string[];
  sheetQuality: number;
  hotBins: number;
  coldBins: number;
  candidates: number;
  elapsedMs: number;
}

export interface TimelineEvent {
  startSec: number;
  endSec: number;
  summary: string;
}

export interface HighlightItem {
  startSec: number;
  endSec: number;
  title: string;
  reason: string;
}

export interface DetailSegment {
  id: string;
  startSec: number;
  endSec: number;
  label: string;
  reason: string;
  priority: "high" | "medium" | "low" | string;
  enabled: boolean;
}

export interface TokenUsage {
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
}

export interface OverviewResult {
  title: string;
  overallSummary: string;
  tags: string[];
  timeline: TimelineEvent[];
  highlights: HighlightItem[];
  detailSegments: DetailSegment[];
  rawResponse: string;
  modelUsed: string;
  usage: TokenUsage;
  elapsedMs: number;
}

export interface SegmentDetailResult {
  segmentId: string;
  label: string;
  startSec: number;
  endSec: number;
  paddedStartSec: number;
  paddedEndSec: number;
  reason: string;
  frames: FrameItem[];
  contactSheets: string[];
  detailedDescription: string;
  keyDetails: string[];
  visibleText: string[];
  objectsAndSubjects: string[];
  extraTags: string[];
  rawResponse: string;
  modelUsed: string;
  usage: TokenUsage;
  elapsedMs: number;
}

export interface EnrichedResult {
  enrichedSummary: string;
  mergedTags: string[];
  keyTakeaways: string[];
  rawResponse: string;
  modelUsed: string;
  usage: TokenUsage;
  elapsedMs: number;
}

export interface VideoRecord {
  id: string;
  filePath: string;
  filename: string;
  outputDir: string;
  status: string;
  errorMessage: string | null;
  meta: VideoMeta | null;
  extraction: ExtractionResult | null;
  overview: OverviewResult | null;
  detailResults: SegmentDetailResult[];
  enriched: EnrichedResult | null;
  createdAt: string;
  updatedAt: string;
}

export interface PipelineProgressEvent {
  videoId: string;
  stage: string;
  progress: number;
  message: string;
  level: "info" | "warn" | "error" | string;
  timestamp: string;
}

export interface ToolStatus {
  ffmpegFound: boolean;
  ffmpegPath: string;
  ffprobeFound: boolean;
  ffprobePath: string;
  workspaceDir: string;
}

export interface ProviderPreset {
  name: string;
  baseUrl: string;
  defaultModel: string;
  hint: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    name: "阿里云百炼 (Qwen-VL)",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    defaultModel: "qwen-vl-max",
    hint: "通义千问视觉大模型，中文理解与拼图识别强，性价比高",
  },
  {
    name: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    defaultModel: "google/gemini-2.5-flash",
    hint: "一个 Key 调用 Gemini / GPT-4o / Claude / Qwen 等全部云端视觉模型",
  },
  {
    name: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    defaultModel: "gpt-4o-mini",
    hint: "官方 OpenAI Vision 接口，支持 gpt-4o / gpt-4o-mini",
  },
  {
    name: "SiliconFlow (硅基流动)",
    baseUrl: "https://api.siliconflow.cn/v1",
    defaultModel: "Qwen/Qwen2.5-VL-72B-Instruct",
    hint: "国内高速视觉模型 API，支持 Qwen2.5-VL 系列",
  },
  {
    name: "Ollama (本地部署)",
    baseUrl: "http://127.0.0.1:11434/v1",
    defaultModel: "qwen2.5vl:7b",
    hint: "完全离线本地视觉模型，无需 API Key，隐私无忧",
  },
  {
    name: "自定义 OpenAI 兼容",
    baseUrl: "http://127.0.0.1:8000/v1",
    defaultModel: "",
    hint: "vLLM / LM Studio / OneAPI / NewAPI 等任意兼容接口",
  },
];

export function fmtClock(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`;
}

export function statusMeta(status: string): { label: string; tone: string } {
  switch (status) {
    case "idle":
      return { label: "待处理", tone: "muted" };
    case "extracting":
      return { label: "抽帧合成中", tone: "active" };
    case "extracted":
      return { label: "已出大图", tone: "info" };
    case "overviewing":
      return { label: "模型总览中", tone: "active" };
    case "overview_done":
      return { label: "总览完成", tone: "warn" };
    case "detailing":
      return { label: "细节精看中", tone: "active" };
    case "enriching":
      return { label: "融合描述中", tone: "active" };
    case "completed":
      return { label: "分析完成", tone: "success" };
    case "error":
      return { label: "出错", tone: "danger" };
    default:
      return { label: status, tone: "muted" };
  }
}

export function collectVideoTags(rec: VideoRecord): string[] {
  const set = new Set<string>();
  rec.enriched?.mergedTags.forEach((t) => set.add(t));
  rec.overview?.tags.forEach((t) => set.add(t));
  rec.detailResults.forEach((d) => d.extraTags.forEach((t) => set.add(t)));
  return Array.from(set);
}

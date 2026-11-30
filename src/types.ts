// JSON contracts use camelCase, matching Rust #[serde(rename_all = "camelCase")].
export type Language = "zh-CN" | "en-US";
export type ThemeMode = "dark" | "light" | "system";
export type MainPage = "search" | "library" | "tags" | "queue" | "prompts" | "settings";
export type TaskKind = "full" | "extract" | "overview" | "detail";
export type QueueStatus = "queued" | "running" | "paused" | "completed" | "failed" | "cancelled";
export type SearchScope = "all" | "video" | "ocr" | "moment";
export type ReorderDirection = "up" | "down" | "top";
export type MatchMode = "AND" | "OR";

export interface VideoMeta {
  pixFmt: string;
  profile: string;
  audioCodec: string;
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

// Retained for existing pipeline/studio consumers and migrated settings.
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

export interface ProviderConfig {
  id: string;
  name: string;
  baseUrl: string;
  apiKey: string;
  models: string[];
  pricePerMillionRmb: number;
  timeoutSec: number;
  enabled: boolean;
  lastLatencyMs: number | null;
  headers: Record<string, string>;
}

export interface StageModelRoute {
  providerId: string;
  model: string;
  imageDetail: "high" | "auto" | "low" | "text" | string;
  temperature: number;
  maxTokens: number;
}

export interface ModelRoutingConfig {
  overview: StageModelRoute;
  detail: StageModelRoute;
  merge: StageModelRoute;
  ask: StageModelRoute;
  useLlmMerge: boolean;
}

export interface AppearanceSettings {
  language: Language;
  theme: ThemeMode;
  density: "comfortable" | "compact";
  closeBehavior: "tray" | "exit";
  reduceMotion: boolean;
  onboardingCompleted: boolean;
}

export interface ConcurrencySettings {
  maxExtractWorkers: number;
  maxVlmWorkers: number;
  maxRetries: number;
  retryBaseDelayMs: number;
  requestCooldownMs: number;
  requestJitterMs: number;
  autoRunDetailPass: boolean;
}

export interface StorageSettings {
  dataDir: string;
  storageLayout: "by_project" | "flat" | string;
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

export interface ScheduleRuleInput {
  id?:string|null;name:string;enabled:boolean;startTime:string;endTime:string;daysOfWeek:number[];
  scopeKind:"all"|"project"|"folder";scopeValue:string;sortOrder:"newest_first"|"oldest_first"|"shortest_first"|"failed_first";
  includeFailed:boolean;overrideModelEnabled:boolean;overrideRouting:ModelRoutingConfig;overrideVlmWorkers:number|null;
  maxVideosPerRun:number;maxTokensPerRun:number;maxCostRmbPerRun:number;consecutiveFailLimit:number;
}
export interface ScheduleRule extends Omit<ScheduleRuleInput,"id"> {id:string;createdAt:string;updatedAt:string;}
export interface ScheduleRun {
  id:string;ruleId:string;ruleName:string;startedAt:string;endedAt:string|null;status:string;
  videosQueued:number;videosCompleted:number;videosFailed:number;tokensUsed:number;estimatedCostRmb:number;stopReason:string;
}
export interface SchedulerStatus {
  enabledRuleCount:number;activeRun:ScheduleRun|null;nextTriggerAt:string|null;nextRuleName:string|null;remainingWindowSec:number|null;
  rules:ScheduleRule[];recentRuns:ScheduleRun[];
}

export interface UpdaterSettings {
  autoCheckOnStartup:boolean; mirrorMode:string; repo:string; customManifestUrl:string; silentInstall:boolean;
}
export interface ErrorLogItem {
  id:string;occurredAt:string;category:string;severity:string;stage:string;videoId:string|null;videoName:string|null;taskId:string|null;providerName:string|null;modelName:string|null;httpStatus:number|null;summary:string;rawError:string;suggestedFix:string;actionTarget:string;
}
export interface ErrorCategoryStat { category:string;label:string;count:number;latestAt:string;topSuggestion:string;actionTarget:string }
export interface ErrorAnalysisReport {totalErrors:number;windowDays:number;healthLevel:string;headline:string;categories:ErrorCategoryStat[];recentErrors:ErrorLogItem[]}
export interface UpdateCheckResult {status:"ok"|"not_configured"|string;currentVersion:string;latestVersion:string;hasUpdate:boolean;pubDate:string|null;releaseNotes:string;downloadUrl:string;mirrorUrl:string;sha256:string|null;sizeBytes:number|null;downloadedPath:string|null}
export interface UpdateDownloadProgress {stage:string;downloadedBytes:number;totalBytes:number;percent:number;speedBps:number;message:string}

export interface AppSettings {
  updater:UpdaterSettings;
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
  appearance: AppearanceSettings;
  concurrency: ConcurrencySettings;
  storage: StorageSettings;
  modelRouting: ModelRoutingConfig;
  customPresets: PromptPreset[];
  ffmpegMirrors: FfmpegMirror[];
}

export interface ProjectInput {
  id: string | null;
  name: string;
  description: string;
  color: string;
  defaultPresetId: string;
  linkedFolders: string[];
}

export interface ProjectRecord extends Omit<ProjectInput, "id"> {
  id: string;
  createdAt: string;
  updatedAt: string;
}

export interface ProjectSummary extends ProjectRecord {
  videoCount: number;
  completedCount: number;
  totalDurationSec: number;
  totalTokens: number;
  estimatedCostRmb: number;
}

export interface VideoListFilter {
  taggedOnly?: boolean;
  projectId?: string | null;
  folder?: string | null;
  starred?: boolean | null;
  status?: string | null;
  query?: string | null;
  tags?: string[];
  matchMode?: MatchMode | string;
  sortBy?: "updated" | "duration" | "filename" | string;
}

export interface ImportResult {
  imported: VideoRecord[];
  skippedDuplicates: VideoRecord[];
  relocated: VideoRecord[];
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
  rejectedFrames: FrameItem[];
  coverPath: string;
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
  renderedPrompt: string;
  renderedSystemPrompt: string;
  estimatedCostRmb: number;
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
  renderedPrompt: string;
  renderedSystemPrompt: string;
  estimatedCostRmb: number;
}

export interface EnrichedResult {
  enrichedSummary: string;
  mergedTags: string[];
  keyTakeaways: string[];
  rawResponse: string;
  modelUsed: string;
  usage: TokenUsage;
  elapsedMs: number;
  renderedPrompt: string;
  renderedSystemPrompt: string;
  estimatedCostRmb: number;
}

export interface ExportedClip {
  id: string;
  startSec: number;
  endSec: number;
  label: string;
  path: string;
  createdAt: string;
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
  projectId: string;
  sourceFolder: string;
  edgeHash: string;
  coverPath: string;
  starred: boolean;
  manualTags: string[];
  exportedClips: ExportedClip[];
}

export interface OcrSearchHit {
  videoId: string;
  videoTitle: string;
  projectId: string;
  timestampSec: number;
  text: string;
}

export interface MomentSearchHit {
  videoId: string;
  videoTitle: string;
  projectId: string;
  startSec: number;
  endSec: number;
  kind: "timeline" | "highlight" | "detail" | string;
  title: string;
  snippet: string;
}

export interface GlobalSearchResult {
  videos: VideoRecord[];
  ocrHits: OcrSearchHit[];
  momentHits: MomentSearchHit[];
}

export interface TagStat {
  tag: string;
  count: number;
}

export interface QueueTask {
  triggerSource?:string;routingOverrideJson?:string|null;
  lastStatusNote: string | null;
  errorCategory: string | null;
  errorId: string | null;
  id: string;
  videoId: string;
  projectId: string;
  taskKind: TaskKind | string;
  status: QueueStatus | string;
  currentStage: string;
  progress: number;
  position: number;
  retryCount: number;
  errorMessage: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface BatchDeleteResult { deletedIds: string[]; skippedRunning: string[]; failed: [string,string][] }
export interface PlaybackInfo {
  streamUrl: string; sourceUrl: string; liveUrlTemplate: string;
  playbackMode: "proxy" | "native" | "probe_native" | "live_transcode";
  proxyReady: boolean; proxyGenerating: boolean; hwEncoder: string;
  codec: string; pixFmt: string; webviewCompatible: boolean; incompatReason: string | null;
}
export interface CoverUpdate { videoId: string; coverPath: string }
export interface PreviewProxyProgress { videoId: string; percent: number; stage: string; message: string }

export interface QueueSnapshot {
  tasks: QueueTask[];
  extractRunning: number;
  vlmRunning: number;
  extractLimit: number;
  vlmLimit: number;
}

export interface PipelineProgressEvent {
  taskId: string;
  videoId: string;
  stage: string;
  progress: number;
  message: string;
  level: "info" | "warn" | "error" | string;
  previewFramePath?: string | null;
  activeSegment?: DetailSegment | null;
  streamChunk?: string | null;
  timestamp: string;
}

export interface ToolStatus {
  ffmpegFound: boolean;
  ffmpegPath: string;
  ffprobeFound: boolean;
  ffprobePath: string;
  workspaceDir: string;
  dataDir: string;
  ffmpegVersion: string;
  ffprobeVersion: string;
}

export interface FfmpegMirror {
  id: string;
  name: string;
  url: string;
  region: "cn" | "global" | "custom" | string;
  description: string;
}

export interface MirrorProbeResult {
  id: string;
  ok: boolean;
  latencyMs: number | null;
  statusCode: number | null;
  error: string | null;
}

export interface FfmpegInstallProgress {
  stage: "downloading" | "extracting" | "verifying" | "done" | "error";
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  speedBps: number;
  message: string;
}

export interface StorageStats {
  dataDir: string;
  framesBytes: number;
  detailFramesBytes: number;
  rejectedFramesBytes: number;
  sheetsBytes: number;
  coversBytes: number;
  exportsBytes: number;
  databaseBytes: number;
  reportsBytes: number;
  otherBytes: number;
  totalBytes: number;
}

export interface CleanupResult {
  deletedFiles: number;
  freedBytes: number;
}

export interface ConnectionTestResult {
  ok: boolean;
  latencyMs: number;
  model: string;
  message: string;
}

export interface ChatCitation {
  sec: number;
  label: string;
}

export interface AskStreamEvent {
  requestId: string;
  videoId: string;
  phase: "preparing" | "thinking" | "answering" | "done" | "error" | "cancelled";
  statusText: string;
  reasoningDelta: string | null;
  contentDelta: string | null;
  message: ChatMessage | null;
  error: string | null;
}

export interface ChatMessage {
  id: string;
  videoId: string;
  role: "user" | "assistant" | string;
  content: string;
  reasoningContent?: string;
  citations: ChatCitation[];
  createdAt: string;
}

export interface ProviderPreset {
  id: string;
  name: string;
  baseUrl: string;
  defaultModel: string;
  hint: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  { id: "dashscope", name: "DashScope", baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1", defaultModel: "qwen-vl-plus", hint: "provider.dashscopeHint" },
  { id: "openrouter", name: "OpenRouter", baseUrl: "https://openrouter.ai/api/v1", defaultModel: "google/gemini-2.5-flash", hint: "provider.openrouterHint" },
  { id: "openai", name: "OpenAI", baseUrl: "https://api.openai.com/v1", defaultModel: "gpt-4o-mini", hint: "provider.openaiHint" },
  { id: "siliconflow", name: "SiliconFlow", baseUrl: "https://api.siliconflow.cn/v1", defaultModel: "Qwen/Qwen2.5-VL-72B-Instruct", hint: "provider.siliconflowHint" },
  { id: "ollama", name: "Ollama", baseUrl: "http://127.0.0.1:11434/v1", defaultModel: "qwen2.5vl:7b", hint: "provider.ollamaHint" },
  { id: "custom", name: "provider.custom", baseUrl: "http://127.0.0.1:8000/v1", defaultModel: "", hint: "provider.customHint" },
];

export function fmtClock(sec: number): string {
  const s = Math.max(0, Math.floor(Number.isFinite(sec) ? sec : 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = String(s % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${r}` : `${String(m).padStart(2, "0")}:${r}`;
}

export function collectVideoTags(rec: VideoRecord): string[] {
  return Array.from(new Set([
    ...(rec.enriched?.mergedTags ?? []), ...(rec.overview?.tags ?? []),
    ...(rec.detailResults ?? []).flatMap(d => d.extraTags), ...(rec.manualTags ?? []),
  ]));
}

export function videoTitle(video: VideoRecord): string {
  return video.overview?.title || video.filename;
}

export function videoTokens(video: VideoRecord): number {
  return (video.overview?.usage.totalTokens ?? 0)
    + (video.enriched?.usage.totalTokens ?? 0)
    + video.detailResults.reduce((sum, d) => sum + d.usage.totalTokens, 0);
}

export function videoCost(video: VideoRecord): number {
  return (video.overview?.estimatedCostRmb ?? 0)
    + (video.enriched?.estimatedCostRmb ?? 0)
    + video.detailResults.reduce((sum, d) => sum + (d.estimatedCostRmb ?? 0), 0);
}

export function statusMeta(status: string): { label: string; tone: string } {
  const tones: Record<string, string> = {
    idle: "muted", queued: "muted", extracting: "info", extracted: "info",
    overviewing: "active", overview_done: "warn", detailing: "active", enriching: "active",
    running: "active", completed: "success", error: "danger", failed: "danger",
    paused: "warn", cancelled: "muted",
  };
  return { label: `status.${status}`, tone: tones[status] ?? "muted" };
}

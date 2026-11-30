import { convertFileSrc, invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open, save } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { translate as t } from "./i18n";
import type {
  ScheduleRule,ScheduleRuleInput,ScheduleRun,SchedulerStatus,
  ErrorAnalysisReport, ErrorLogItem, UpdateCheckResult, UpdateDownloadProgress,
  BatchDeleteResult, PlaybackInfo, CoverUpdate, PreviewProxyProgress,
  AppSettings, ChatMessage, CleanupResult, ConnectionTestResult, DetailSegment,
  ExportedClip, FfmpegInstallProgress, FfmpegMirror, GlobalSearchResult, ImportResult,
  MatchMode, MirrorProbeResult, ModelEndpoint, PipelineProgressEvent, ProjectInput,
  ProjectRecord, ProjectSummary, PromptPreset, ProviderConfig, QueueSnapshot, QueueTask,
  ReorderDirection, SearchScope, StorageStats, TagStat, TaskKind, ToolStatus,
  VideoListFilter, VideoRecord,
} from "./types";

export const api = {
  getSchedulerStatus:()=>invoke<SchedulerStatus>("get_scheduler_status"),
  upsertScheduleRule:(rule:ScheduleRuleInput)=>invoke<ScheduleRule>("upsert_schedule_rule",{rule}),
  toggleScheduleRule:(ruleId:string,enabled:boolean)=>invoke<ScheduleRule>("toggle_schedule_rule",{ruleId,enabled}),
  deleteScheduleRule:(ruleId:string)=>invoke<void>("delete_schedule_rule",{ruleId}),
  triggerScheduleRuleNow:(ruleId:string)=>invoke<ScheduleRun>("trigger_schedule_rule_now",{ruleId}),
  stopActiveScheduleRun:(runId:string)=>invoke<ScheduleRun>("stop_active_schedule_run",{runId}),
  onSchedulerUpdated:(callback:(status:SchedulerStatus)=>void):Promise<UnlistenFn>=>listen<SchedulerStatus>("scheduler-updated",event=>callback(event.payload)),
  getErrorAnalysis:(days=7,limit=50)=>invoke<ErrorAnalysisReport>("get_error_analysis",{days,limit}),
  getError:(errorId:string)=>invoke<ErrorLogItem|null>("get_error",{errorId}),
  clearErrorLogs:()=>invoke<number>("clear_error_logs"),
  exportDiagnosticReport:(destZipPath:string,days:number)=>invoke<string>("export_diagnostic_report",{destZipPath,days}),
  checkAppUpdate:(mirrorMode?:string,customUrl?:string)=>invoke<UpdateCheckResult>("check_app_update",{mirrorMode:mirrorMode??null,customUrl:customUrl??null}),
  downloadAppUpdate:(downloadUrl:string,version:string,expectedSha256?:string|null)=>invoke<string>("download_app_update",{downloadUrl,version,expectedSha256:expectedSha256??null}),
  cancelAppUpdateDownload:()=>invoke<void>("cancel_app_update_download"),
  installDownloadedUpdate:(installerPath:string,silent:boolean,pauseRunningTasks:boolean)=>invoke<void>("install_downloaded_update",{installerPath,silent,pauseRunningTasks}),
  onDiagnosticsUpdated:(callback:()=>void):Promise<UnlistenFn>=>listen("diagnostics-updated",callback),
  onUpdateProgress:(callback:(progress:UpdateDownloadProgress)=>void):Promise<UnlistenFn>=>listen<UpdateDownloadProgress>("app-update-progress",event=>callback(event.payload)),
  onUpdateChecked:(callback:(result:UpdateCheckResult)=>void):Promise<UnlistenFn>=>listen<UpdateCheckResult>("app-update-checked",event=>callback(event.payload)),

  reportFrontendError: (stage: string, summary: string, rawError: string, contextJson?: string) =>
    invoke<void>("report_frontend_error", { stage, summary, rawError, contextJson: contextJson ?? null }),
  getAppVersion: () => invoke<string>("get_app_version"),
  getToolStatus: () => invoke<ToolStatus>("get_tool_status"),
  getSettings: () => invoke<AppSettings>("get_settings"),
  saveSettings: (settings: AppSettings) => invoke<AppSettings>("save_settings", { settings }),
  getFfmpegMirrors: () => invoke<FfmpegMirror[]>("get_ffmpeg_mirrors"),
  probeFfmpegMirrors: (customUrl?: string | null) =>
    invoke<MirrorProbeResult[]>("probe_ffmpeg_mirrors", { customUrl: customUrl || null }),
  installFfmpegFromMirror: (url: string) => invoke<ToolStatus>("install_ffmpeg_from_mirror", { url }),
  getStorageStats: () => invoke<StorageStats>("get_storage_stats"),
  changeDataDir: (newDir: string, migrate: boolean) => invoke<ToolStatus>("change_data_dir", { newDir, migrate }),
  cleanupIntermediateFrames: (projectId?: string | null) =>
    invoke<CleanupResult>("cleanup_intermediate_frames", { projectId: projectId || null }),
  exportDataBackup: (destZipPath: string) => invoke<string>("export_data_backup", { destZipPath }),

  listProviders: () => invoke<ProviderConfig[]>("list_providers"),
  upsertProvider: (provider: ProviderConfig) => invoke<ProviderConfig>("upsert_provider", { provider }),
  deleteProvider: (providerId: string) => invoke<void>("delete_provider", { providerId }),
  testProviderConnection: (provider: ProviderConfig, model?: string | null) =>
    invoke<ConnectionTestResult>("test_provider_connection", { provider, model: model || null }),
  fetchProviderModels: (provider: ProviderConfig) => invoke<string[]>("fetch_provider_models", { provider }),

  listProjects: () => invoke<ProjectSummary[]>("list_projects"),
  upsertProject: (project: ProjectInput) => invoke<ProjectRecord>("upsert_project", { project }),
  deleteProject: (projectId: string, moveVideosTo?: string | null) =>
    invoke<void>("delete_project", { projectId, moveVideosTo: moveVideosTo || null }),
  importVideos: (paths: string[], projectId = "default", recursive = false) =>
    invoke<ImportResult>("import_videos", { paths, projectId, recursive }),
  syncProjectFolders: (projectId: string) => invoke<ImportResult>("sync_project_folders", { projectId }),
  listVideos: (filter: VideoListFilter = {}) => invoke<VideoRecord[]>("list_videos", { filter }),
  getVideo: (videoId: string) => invoke<VideoRecord | null>("get_video", { videoId }),
  moveVideosToProject: (videoIds: string[], projectId: string) =>
    invoke<void>("move_videos_to_project", { videoIds, projectId }),
  toggleVideoStar: (videoId: string, starred: boolean) => invoke<VideoRecord>("toggle_video_star", { videoId, starred }),
  setVideoCover: (videoId: string, framePath: string) => invoke<VideoRecord>("set_video_cover", { videoId, framePath }),
  updateVideoSummary: (videoId: string, title: string, enrichedSummary: string) =>
    invoke<VideoRecord>("update_video_summary", { videoId, title, enrichedSummary }),
  deleteVideo: (videoId: string, deleteArtifacts = false) => invoke<void>("delete_video", { videoId, deleteArtifacts }),
  deleteVideos: (videoIds: string[], deleteArtifacts = false, forceCancelRunning = false) => invoke<BatchDeleteResult>("delete_videos", {videoIds,deleteArtifacts,forceCancelRunning}),
  backfillMissingCovers: () => invoke<number>("backfill_missing_covers"),
  getVideoPlaybackInfo: (videoId:string) => invoke<PlaybackInfo>("get_video_playback_info",{videoId}),
  ensurePreviewProxy: (videoId:string) => invoke<PlaybackInfo>("ensure_preview_proxy",{videoId}),
  cancelPreviewProxy: (videoId:string) => invoke<PlaybackInfo>("cancel_preview_proxy",{videoId}),
  stopLiveStream: () => invoke<void>("stop_live_stream"),
  globalSearch: (query: string, scope: SearchScope = "all") => invoke<GlobalSearchResult>("global_search", { query, scope }),

  listTagsSummary: (projectId?: string | null, folder?: string | null) =>
    invoke<TagStat[]>("list_tags_summary", { projectId: projectId || null, folder: folder || null }),
  filterVideosByTags: (tags: string[], matchMode: MatchMode, projectId?: string | null, folder?: string | null) =>
    invoke<VideoRecord[]>("filter_videos_by_tags", { tags, matchMode, projectId: projectId || null, folder: folder || null }),
  updateVideoTags: (videoId: string, tags: string[]) => invoke<VideoRecord>("update_video_tags", { videoId, tags }),
  mergeTags: (sourceTags: string[], targetTag: string) => invoke<number>("merge_tags", { sourceTags, targetTag }),
  renameTag: (oldTag: string, newTag: string) => invoke<number>("rename_tag", { oldTag, newTag }),
  deleteTag: (target: string) => invoke<number>("delete_tag", { target }),

  enqueueTasks: (videoIds: string[], taskKind: TaskKind = "full") => invoke<QueueTask[]>("enqueue_tasks", { videoIds, taskKind }),
  listQueueTasks: () => invoke<QueueSnapshot>("list_queue_tasks"),
  reorderQueueTask: (taskId: string, direction: ReorderDirection) => invoke<QueueTask[]>("reorder_queue_task", { taskId, direction }),
  pauseQueueTask: (taskId: string) => invoke<QueueTask>("pause_queue_task", { taskId }),
  resumeQueueTask: (taskId: string) => invoke<QueueTask>("resume_queue_task", { taskId }),
  cancelQueueTask: (taskId: string) => invoke<QueueTask>("cancel_queue_task", { taskId }),
  retryQueueTask: (taskId: string) => invoke<QueueTask>("retry_queue_task", { taskId }),
  clearCompletedTasks: () => invoke<number>("clear_completed_tasks"),

  updateDetailSegments: (videoId: string, segments: DetailSegment[]) => invoke<VideoRecord>("update_detail_segments", { videoId, segments }),
  exportVideoClip: (videoId: string, startSec: number, endSec: number, label: string) =>
    invoke<ExportedClip>("export_video_clip", { videoId, startSec, endSec, label }),
  askVideo: (videoId: string, question: string) => invoke<ChatMessage>("ask_video", { videoId, question }),
  listVideoChats: (videoId: string) => invoke<ChatMessage[]>("list_video_chats", { videoId }),
  clearVideoChats: (videoId: string) => invoke<void>("clear_video_chats", { videoId }),
  getPromptPresets: () => invoke<PromptPreset[]>("get_prompt_presets"),
  saveCustomPreset: (preset: PromptPreset) => invoke<PromptPreset[]>("save_custom_preset", { preset }),
  deleteCustomPreset: (presetId: string) => invoke<PromptPreset[]>("delete_custom_preset", { presetId }),
  getMarkdownReport: (videoId: string) => invoke<string>("get_markdown_report", { videoId }),
  exportMarkdownReport: (videoId: string, destPath: string) => invoke<string>("export_markdown_report", { videoId, destPath }),

  testModelConnection: (endpoint: ModelEndpoint) => invoke<string>("test_model_connection", { endpoint }),

  onCoversUpdated: (callback:(updates:CoverUpdate[])=>void):Promise<UnlistenFn> => listen<CoverUpdate[]>("covers-updated",event=>callback(event.payload)),
  onProxyProgress: (callback:(progress:PreviewProxyProgress)=>void):Promise<UnlistenFn> => listen<PreviewProxyProgress>("preview-proxy-progress",event=>callback(event.payload)),
  onProgress: (callback: (event: PipelineProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PipelineProgressEvent>("pipeline-progress", event => callback(event.payload)),
  onQueueUpdated: (callback: (snapshot: QueueSnapshot) => void): Promise<UnlistenFn> =>
    listen<QueueSnapshot>("queue-updated", event => callback(event.payload)),
  onInstallProgress: (callback: (progress: FfmpegInstallProgress) => void): Promise<UnlistenFn> =>
    listen<FfmpegInstallProgress>("ffmpeg-install-progress", event => callback(event.payload)),
  onFileDrop: async (callback: (paths: string[] | null) => void): Promise<UnlistenFn> => {
    if (!isTauri()) return () => {};
    return getCurrentWindow().onDragDropEvent(event => {
      if (event.payload.type === "drop") callback(event.payload.paths);
      else if (event.payload.type === "enter" || event.payload.type === "over") callback([]);
      else callback(null);
    });
  },

  assetUrl: (path: string): string => path ? path.startsWith("data:image/") ? path : convertFileSrc(path) : "",
  openInOs: (path: string) => openPath(path),
  isDesktop: () => isTauri(),
  pickVideoFiles: async (): Promise<string[]> => {
    const result = await open({ multiple: true, title: t("dialog.videos"), filters: [{
      name: t("dialog.videoFiles"), extensions: ["mp4", "mov", "m4v", "avi", "mkv", "webm", "mpg", "mpeg", "wmv", "flv", "ts", "mts", "m2ts"],
    }] });
    return result ? (Array.isArray(result) ? result : [result]) : [];
  },
  pickFolder: async (title = t("dialog.folder")): Promise<string | null> => {
    const result = await open({ directory: true, multiple: false, title });
    return typeof result === "string" ? result : null;
  },
  pickExecutable: async (title: string): Promise<string | null> => {
    const result = await open({ multiple: false, title, filters: [{ name: t("dialog.executable"), extensions: ["exe"] }] });
    return typeof result === "string" ? result : null;
  },
  pickSaveMarkdown: (defaultName: string) => save({ title: t("dialog.markdown"), defaultPath: defaultName, filters: [{ name: "Markdown", extensions: ["md"] }] }),
  pickSaveBackup: () => save({ title: t("dialog.backup"), defaultPath: `videoscan-backup-${new Date().toISOString().slice(0, 10)}.zip`, filters: [{ name: "ZIP", extensions: ["zip"] }] }),
};

// A single place for browser file downloads; no filesystem plugin is required.
export function downloadText(filename: string, content: string, mime = "application/json"): void {
  const url = URL.createObjectURL(new Blob([content], { type: mime }));
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

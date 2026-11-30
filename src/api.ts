import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import type {
  AppSettings,
  DetailSegment,
  ModelEndpoint,
  PipelineProgressEvent,
  PromptPreset,
  ToolStatus,
  VideoRecord,
} from "./types";

export const api = {
  getToolStatus: () => invoke<ToolStatus>("get_tool_status"),
  getSettings: () => invoke<AppSettings>("get_settings"),
  saveSettings: (settings: AppSettings) =>
    invoke<AppSettings>("save_settings", { settings }),
  getPromptPresets: () => invoke<PromptPreset[]>("get_prompt_presets"),
  testModelConnection: (endpoint: ModelEndpoint) =>
    invoke<string>("test_model_connection", { endpoint }),

  importVideos: (paths: string[], recursive = false) =>
    invoke<VideoRecord[]>("import_videos", { paths, recursive }),
  listVideos: (query?: string, tag?: string) =>
    invoke<VideoRecord[]>("list_videos", {
      query: query || null,
      tag: tag || null,
    }),
  getVideo: (videoId: string) =>
    invoke<VideoRecord | null>("get_video", { videoId }),
  deleteVideo: (videoId: string, deleteArtifacts = false) =>
    invoke<void>("delete_video", { videoId, deleteArtifacts }),
  updateDetailSegments: (videoId: string, segments: DetailSegment[]) =>
    invoke<VideoRecord>("update_detail_segments", { videoId, segments }),

  runExtractStage: (videoId: string) =>
    invoke<VideoRecord>("run_extract_stage", { videoId }),
  runOverviewStage: (videoId: string) =>
    invoke<VideoRecord>("run_overview_stage", { videoId }),
  runDetailStage: (videoId: string) =>
    invoke<VideoRecord>("run_detail_stage", { videoId }),
  runFullWorkflow: (videoId: string) =>
    invoke<VideoRecord>("run_full_workflow", { videoId }),
  runBatchWorkflow: (videoIds: string[]) =>
    invoke<string[]>("run_batch_workflow", { videoIds }),

  getMarkdownReport: (videoId: string) =>
    invoke<string>("get_markdown_report", { videoId }),
  exportMarkdownReport: (videoId: string, destPath: string) =>
    invoke<string>("export_markdown_report", { videoId, destPath }),

  onProgress: (cb: (ev: PipelineProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PipelineProgressEvent>("pipeline-progress", (e) => cb(e.payload)),

  assetUrl: (filePath: string): string => {
    if (!filePath) return "";
    return convertFileSrc(filePath);
  },

  pickVideoFiles: async (): Promise<string[]> => {
    const res = await open({
      multiple: true,
      title: "选择要分析的视频文件",
      filters: [
        {
          name: "视频文件",
          extensions: [
            "mp4",
            "mov",
            "m4v",
            "avi",
            "mkv",
            "webm",
            "mpg",
            "mpeg",
            "wmv",
            "flv",
            "ts",
          ],
        },
      ],
    });
    if (!res) return [];
    return Array.isArray(res) ? res : [res];
  },

  pickFolder: async (title = "选择视频文件夹"): Promise<string | null> => {
    const res = await open({
      directory: true,
      multiple: false,
      title,
    });
    return typeof res === "string" ? res : null;
  },

  pickSaveMarkdown: async (defaultName: string): Promise<string | null> => {
    const res = await save({
      title: "导出 Markdown 视频分析报告",
      defaultPath: defaultName,
      filters: [{ name: "Markdown", extensions: ["md"] }],
    });
    return res || null;
  },

  openInOs: (path: string) => openPath(path),
};

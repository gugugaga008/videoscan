import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { PipelineWorkbench } from "./components/PipelineWorkbench";
import { PromptStudio } from "./components/PromptStudio";
import { SettingsPanel } from "./components/SettingsPanel";
import { Sidebar, type MainTab } from "./components/Sidebar";
import {
  collectVideoTags,
  type AppSettings,
  type DetailSegment,
  type PipelineProgressEvent,
  type PromptPreset,
  type ToolStatus,
  type VideoRecord,
} from "./types";

export default function App() {
  const [videos, setVideos] = useState<VideoRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<MainTab>("workspace");
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [presets, setPresets] = useState<PromptPreset[]>([]);
  const [toolStatus, setToolStatus] = useState<ToolStatus | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedTag, setSelectedTag] = useState("");
  const [busyVideoId, setBusyVideoId] = useState<string | null>(null);
  const [logsByVideo, setLogsByVideo] = useState<
    Record<string, PipelineProgressEvent[]>
  >({});
  const [toast, setToast] = useState<string | null>(null);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => {
      setToast((prev) => (prev === msg ? null : prev));
    }, 3200);
  }, []);

  const refreshVideos = useCallback(
    async (q = searchQuery, t = selectedTag) => {
      try {
        const list = await api.listVideos(q, t);
        setVideos(list);
        if (list.length > 0 && !selectedId) {
          setSelectedId(list[0].id);
        }
      } catch (e) {
        showToast(`读取视频列表失败: ${e}`);
      }
    },
    [searchQuery, selectedTag, selectedId, showToast]
  );

  // Initial load
  useEffect(() => {
    (async () => {
      try {
        const [st, cfg, ps, list] = await Promise.all([
          api.getToolStatus(),
          api.getSettings(),
          api.getPromptPresets(),
          api.listVideos(),
        ]);
        setToolStatus(st);
        setSettings(cfg);
        setPresets(ps);
        setVideos(list);
        if (list.length > 0) setSelectedId(list[0].id);
      } catch (e) {
        showToast(`初始化失败: ${e}`);
      }
    })();
  }, [showToast]);

  // Search / Tag reactive refresh
  useEffect(() => {
    const timer = setTimeout(() => {
      refreshVideos(searchQuery, selectedTag);
    }, 150);
    return () => clearTimeout(timer);
  }, [searchQuery, selectedTag, refreshVideos]);

  // Subscribe to streaming backend progress events
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    api
      .onProgress((ev) => {
        setLogsByVideo((prev) => {
          const cur = prev[ev.videoId] || [];
          return {
            ...prev,
            [ev.videoId]: [...cur.slice(-120), ev],
          };
        });
      })
      .then((fn) => {
        unlisten = fn;
      });
    return () => {
      if (unlisten) unlisten();
    };
  }, []);

  const selectedVideo = useMemo(
    () => videos.find((v) => v.id === selectedId) || null,
    [videos, selectedId]
  );

  const allTags = useMemo(() => {
    const map = new Map<string, number>();
    videos.forEach((v) => {
      collectVideoTags(v).forEach((t) => {
        map.set(t, (map.get(t) || 0) + 1);
      });
    });
    return Array.from(map.entries())
      .sort((a, b) => b[1] - a[1])
      .map(([t]) => t);
  }, [videos]);

  const replaceRecord = (updated: VideoRecord) => {
    setVideos((prev) => {
      const exists = prev.some((v) => v.id === updated.id);
      if (exists) return prev.map((v) => (v.id === updated.id ? updated : v));
      return [updated, ...prev];
    });
  };

  const handleImportFiles = async () => {
    const paths = await api.pickVideoFiles();
    if (paths.length === 0) return;
    try {
      const added = await api.importVideos(paths, false);
      await refreshVideos();
      if (added.length > 0) {
        setSelectedId(added[0].id);
        setActiveTab("workspace");
        showToast(`已导入 ${added.length} 个视频`);
      }
    } catch (e) {
      showToast(`导入失败: ${e}`);
    }
  };

  const handleImportFolder = async () => {
    const dir = await api.pickFolder("选择包含视频的文件夹");
    if (!dir) return;
    try {
      const added = await api.importVideos([dir], true);
      await refreshVideos();
      if (added.length > 0) {
        setSelectedId(added[0].id);
        setActiveTab("workspace");
        showToast(`从文件夹导入 ${added.length} 个视频`);
      } else {
        showToast("该文件夹下未找到支持的视频文件");
      }
    } catch (e) {
      showToast(`导入文件夹失败: ${e}`);
    }
  };

  const handleDeleteVideo = async (id: string) => {
    try {
      await api.deleteVideo(id, false);
      setVideos((prev) => {
        const next = prev.filter((v) => v.id !== id);
        if (selectedId === id) {
          setSelectedId(next[0]?.id || null);
        }
        return next;
      });
      showToast("已从列表移除该视频");
    } catch (e) {
      showToast(`删除失败: ${e}`);
    }
  };

  const runWithBusy = async (
    videoId: string,
    fn: () => Promise<VideoRecord>,
    okMsg: string
  ) => {
    if (busyVideoId) return;
    setBusyVideoId(videoId);
    try {
      const updated = await fn();
      replaceRecord(updated);
      showToast(okMsg);
    } catch (e) {
      showToast(`执行失败: ${e}`);
      const latest = await api.getVideo(videoId).catch(() => null);
      if (latest) replaceRecord(latest);
    } finally {
      setBusyVideoId(null);
    }
  };

  const handleBatchAnalyze = async () => {
    if (busyVideoId) return;
    const targets = videos
      .filter((v) => v.status !== "completed")
      .map((v) => v.id);
    if (targets.length === 0) return;

    setBusyVideoId(targets[0]);
    try {
      for (const vid of targets) {
        setBusyVideoId(vid);
        setSelectedId(vid);
        try {
          const updated = await api.runFullWorkflow(vid);
          replaceRecord(updated);
        } catch {
          const latest = await api.getVideo(vid).catch(() => null);
          if (latest) replaceRecord(latest);
        }
      }
      showToast(`批量处理完成（共 ${targets.length} 个视频）`);
    } finally {
      setBusyVideoId(null);
    }
  };

  const handleUpdateSegments = async (
    videoId: string,
    segs: DetailSegment[]
  ) => {
    const updated = await api.updateDetailSegments(videoId, segs);
    replaceRecord(updated);
    showToast("细节片段列表已保存");
  };

  const handleSaveSettings = async (next: AppSettings) => {
    const saved = await api.saveSettings(next);
    setSettings(saved);
    const st = await api.getToolStatus();
    setToolStatus(st);
    showToast("配置已保存");
  };

  const handleCopyMarkdown = async (videoId: string) => {
    try {
      const md = await api.getMarkdownReport(videoId);
      await navigator.clipboard.writeText(md);
      showToast("Markdown 报告已复制到剪贴板");
    } catch (e) {
      showToast(`复制失败: ${e}`);
    }
  };

  const handleExportMarkdown = async (videoId: string, defaultName: string) => {
    const dest = await api.pickSaveMarkdown(defaultName);
    if (!dest) return;
    try {
      await api.exportMarkdownReport(videoId, dest);
      showToast(`已导出报告至 ${dest}`);
    } catch (e) {
      showToast(`导出失败: ${e}`);
    }
  };

  const currentLogs = selectedVideo ? logsByVideo[selectedVideo.id] || [] : [];
  const latestProgress =
    currentLogs.length > 0 ? currentLogs[currentLogs.length - 1] : null;

  return (
    <div className="app-shell">
      <Sidebar
        videos={videos}
        selectedId={selectedId}
        activeTab={activeTab}
        toolStatus={toolStatus}
        searchQuery={searchQuery}
        selectedTag={selectedTag}
        allTags={allTags}
        busyVideoId={busyVideoId}
        onSelectVideo={setSelectedId}
        onChangeTab={setActiveTab}
        onSearchChange={setSearchQuery}
        onTagChange={setSelectedTag}
        onImportFiles={handleImportFiles}
        onImportFolder={handleImportFolder}
        onBatchAnalyze={handleBatchAnalyze}
        onDeleteVideo={handleDeleteVideo}
      />

      {activeTab === "workspace" && (
        <PipelineWorkbench
          video={selectedVideo}
          busy={!!busyVideoId && busyVideoId === selectedVideo?.id}
          logs={currentLogs}
          latestProgress={latestProgress}
          onImportFiles={handleImportFiles}
          onImportFolder={handleImportFolder}
          onRunFull={(id) =>
            runWithBusy(id, () => api.runFullWorkflow(id), "全流程分析完成")
          }
          onRunExtract={(id) =>
            runWithBusy(id, () => api.runExtractStage(id), "抽帧与合成大图完成")
          }
          onRunOverview={(id) =>
            runWithBusy(id, () => api.runOverviewStage(id), "模型总览分析完成")
          }
          onRunDetail={(id) =>
            runWithBusy(
              id,
              () => api.runDetailStage(id),
              "二次抽帧、细节精看与描述融合完成"
            )
          }
          onUpdateSegments={handleUpdateSegments}
          onCopyMarkdown={handleCopyMarkdown}
          onExportMarkdown={handleExportMarkdown}
          onGoSettings={() => setActiveTab("settings")}
          onGoPrompts={() => setActiveTab("prompts")}
        />
      )}

      {activeTab === "prompts" && settings && (
        <PromptStudio
          settings={settings}
          presets={presets}
          onSave={handleSaveSettings}
        />
      )}

      {activeTab === "settings" && settings && (
        <SettingsPanel
          settings={settings}
          toolStatus={toolStatus}
          onSave={handleSaveSettings}
        />
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}

import React from "react";
import {
  FileVideo,
  FolderOpen,
  Layers,
  Play,
  Search,
  Settings,
  Sparkles,
  Trash2,
  Wand2,
} from "lucide-react";
import {
  collectVideoTags,
  fmtClock,
  statusMeta,
  type ToolStatus,
  type VideoRecord,
} from "../types";

export type MainTab = "workspace" | "prompts" | "settings";

interface SidebarProps {
  videos: VideoRecord[];
  selectedId: string | null;
  activeTab: MainTab;
  toolStatus: ToolStatus | null;
  searchQuery: string;
  selectedTag: string;
  allTags: string[];
  busyVideoId: string | null;
  onSelectVideo: (id: string) => void;
  onChangeTab: (tab: MainTab) => void;
  onSearchChange: (q: string) => void;
  onTagChange: (tag: string) => void;
  onImportFiles: () => void;
  onImportFolder: () => void;
  onBatchAnalyze: () => void;
  onDeleteVideo: (id: string) => void;
}

export const Sidebar: React.FC<SidebarProps> = ({
  videos,
  selectedId,
  activeTab,
  toolStatus,
  searchQuery,
  selectedTag,
  allTags,
  busyVideoId,
  onSelectVideo,
  onChangeTab,
  onSearchChange,
  onTagChange,
  onImportFiles,
  onImportFolder,
  onBatchAnalyze,
  onDeleteVideo,
}) => {
  const ffmpegOk = toolStatus?.ffmpegFound && toolStatus?.ffprobeFound;
  const pendingCount = videos.filter((v) => v.status !== "completed").length;

  return (
    <aside className="sidebar">
      <div className="sidebar-brand">
        <div className="brand-left">
          <div className="brand-logo">
            <Sparkles size={17} />
          </div>
          <div>
            <div className="brand-title">VideoScan</div>
            <div className="brand-sub">分层抽帧 · 视觉精析</div>
          </div>
        </div>
        <span
          className={`health-dot ${ffmpegOk ? "" : "bad"}`}
          title={
            toolStatus
              ? `ffmpeg: ${toolStatus.ffmpegPath}\nffprobe: ${toolStatus.ffprobePath}`
              : "正在检测 FFmpeg..."
          }
        >
          {ffmpegOk ? "FFmpeg 就绪" : "缺 FFmpeg"}
        </span>
      </div>

      <div className="sidebar-actions">
        <button className="btn btn-primary" onClick={onImportFiles}>
          <FileVideo size={14} /> 导入视频
        </button>
        <button className="btn" onClick={onImportFolder}>
          <FolderOpen size={14} /> 导入文件夹
        </button>
      </div>

      {pendingCount > 1 && (
        <div style={{ padding: "0 14px 10px" }}>
          <button
            className="btn btn-accent"
            style={{ width: "100%" }}
            disabled={!!busyVideoId}
            onClick={onBatchAnalyze}
          >
            <Play size={13} /> 批量分析未完成 ({pendingCount})
          </button>
        </div>
      )}

      <div className="sidebar-search">
        <div className="search-box">
          <Search size={14} />
          <input
            value={searchQuery}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="搜索标题、描述、标签、画面文字..."
          />
        </div>
        {allTags.length > 0 && (
          <div className="tag-filter-row">
            {selectedTag && (
              <button
                className="tag-chip active"
                onClick={() => onTagChange("")}
              >
                全部 ×
              </button>
            )}
            {allTags.slice(0, 18).map((tag) => (
              <button
                key={tag}
                className={`tag-chip ${selectedTag === tag ? "active" : ""}`}
                onClick={() => onTagChange(selectedTag === tag ? "" : tag)}
              >
                #{tag}
              </button>
            ))}
          </div>
        )}
      </div>

      <div className="video-list">
        {videos.length === 0 ? (
          <div
            style={{
              padding: "28px 14px",
              textAlign: "center",
              color: "var(--text-dim)",
              fontSize: 12,
            }}
          >
            暂无视频素材
            <br />
            点击上方导入单个视频或整个目录
          </div>
        ) : (
          videos.map((v) => {
            const st = statusMeta(v.status);
            const tags = collectVideoTags(v);
            const displayTitle = v.overview?.title || v.filename;
            const isSelected = selectedId === v.id && activeTab === "workspace";
            return (
              <div
                key={v.id}
                className={`video-item ${isSelected ? "selected" : ""}`}
                onClick={() => {
                  onSelectVideo(v.id);
                  onChangeTab("workspace");
                }}
              >
                <div className="video-item-top">
                  <div className="video-item-title" title={displayTitle}>
                    {displayTitle}
                  </div>
                  <span className={`badge badge-${st.tone}`}>{st.label}</span>
                </div>
                <div className="video-item-meta">
                  <span>{v.meta ? fmtClock(v.meta.duration) : "--:--"}</span>
                  {v.meta && (
                    <span>
                      {v.meta.width}×{v.meta.height}
                    </span>
                  )}
                  {v.extraction && <span>{v.extraction.frames.length}帧</span>}
                  <button
                    className="icon-btn"
                    style={{ marginLeft: "auto" }}
                    title="移除该视频记录"
                    onClick={(e) => {
                      e.stopPropagation();
                      onDeleteVideo(v.id);
                    }}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
                {tags.length > 0 && (
                  <div className="video-item-tags">
                    {tags.slice(0, 4).map((t) => (
                      <span key={t} className="mini-tag">
                        {t}
                      </span>
                    ))}
                    {tags.length > 4 && (
                      <span className="mini-tag">+{tags.length - 4}</span>
                    )}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      <nav className="sidebar-nav">
        <button
          className={`nav-btn ${activeTab === "workspace" ? "active" : ""}`}
          onClick={() => onChangeTab("workspace")}
        >
          <Layers size={16} />
          <span>分析工作台</span>
        </button>
        <button
          className={`nav-btn ${activeTab === "prompts" ? "active" : ""}`}
          onClick={() => onChangeTab("prompts")}
        >
          <Wand2 size={16} />
          <span>提示词工坊</span>
        </button>
        <button
          className={`nav-btn ${activeTab === "settings" ? "active" : ""}`}
          onClick={() => onChangeTab("settings")}
        >
          <Settings size={16} />
          <span>模型与参数</span>
        </button>
      </nav>
    </aside>
  );
};

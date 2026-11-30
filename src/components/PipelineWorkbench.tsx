import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronRight,
  Copy,
  Download,
  ExternalLink,
  Eye,
  Film,
  FolderOpen,
  Grid,
  Image as ImageIcon,
  Layers,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Save,
  Sparkles,
  Terminal,
  Trash2,
  X,
  ZoomIn,
} from "lucide-react";
import { api } from "../api";
import {
  collectVideoTags,
  fmtClock,
  statusMeta,
  type DetailSegment,
  type PipelineProgressEvent,
  type VideoRecord,
} from "../types";

type StageTab = "extract" | "overview" | "segments" | "detail" | "final";

interface PipelineWorkbenchProps {
  video: VideoRecord | null;
  busy: boolean;
  logs: PipelineProgressEvent[];
  latestProgress: PipelineProgressEvent | null;
  onImportFiles: () => void;
  onImportFolder: () => void;
  onRunFull: (id: string) => void;
  onRunExtract: (id: string) => void;
  onRunOverview: (id: string) => void;
  onRunDetail: (id: string) => void;
  onUpdateSegments: (id: string, segs: DetailSegment[]) => Promise<void>;
  onCopyMarkdown: (id: string) => void;
  onExportMarkdown: (id: string, defaultName: string) => void;
  onGoSettings: () => void;
  onGoPrompts: () => void;
}

export const PipelineWorkbench: React.FC<PipelineWorkbenchProps> = ({
  video,
  busy,
  logs,
  latestProgress,
  onImportFiles,
  onImportFolder,
  onRunFull,
  onRunExtract,
  onRunOverview,
  onRunDetail,
  onUpdateSegments,
  onCopyMarkdown,
  onExportMarkdown,
  onGoSettings,
  onGoPrompts,
}) => {
  const [stageTab, setStageTab] = useState<StageTab>("extract");
  const [showLogs, setShowLogs] = useState(false);
  const [compareMode, setCompareMode] = useState<"merged" | "compare">(
    "compare"
  );
  const [lightbox, setLightbox] = useState<{
    src: string;
    caption: string;
    filePath: string;
  } | null>(null);
  const [editingSegs, setEditingSegs] = useState<DetailSegment[]>([]);
  const [segsDirty, setSegsDirty] = useState(false);

  // Sync segment editor state when video changes
  useEffect(() => {
    if (video?.overview) {
      setEditingSegs(video.overview.detailSegments);
      setSegsDirty(false);
    } else {
      setEditingSegs([]);
      setSegsDirty(false);
    }
  }, [video?.id, video?.overview?.detailSegments]);

  // Auto-select most informative tab when switching videos
  useEffect(() => {
    if (!video) return;
    if (video.enriched) setStageTab("final");
    else if (video.detailResults.length > 0) setStageTab("detail");
    else if (video.overview) setStageTab("overview");
    else setStageTab("extract");
  }, [video?.id]);

  if (!video) {
    return (
      <div className="main-area">
        <div className="empty-state">
          <div className="empty-card">
            <Sparkles size={34} color="var(--accent)" style={{ marginBottom: 10 }} />
            <h2 style={{ margin: "0 0 8px", color: "var(--text)" }}>
              VideoScan · 分层视觉视频分析工作台
            </h2>
            <p style={{ margin: 0, fontSize: 13 }}>
              不用自己翻看几十分钟的历史录像——先由原生 Rust
              自适应抽帧器合成总览大图交给视觉模型全局理解，再自动挑出细节丰富的片段二次高清抽帧精看，最后将细节融入终版视频描述与标签库。
            </p>
            <div className="workflow-preview">
              <span className="wf-step">1. 自适应抽帧</span>
              <ChevronRight size={14} />
              <span className="wf-step">2. 合成总览大图</span>
              <ChevronRight size={14} />
              <span className="wf-step">3. 模型总览 + 挑细节段</span>
              <ChevronRight size={14} />
              <span className="wf-step">4. 片段二次密抽</span>
              <ChevronRight size={14} />
              <span className="wf-step">5. 细节精看 & 融合描述</span>
            </div>
            <div style={{ display: "flex", gap: 10, justifyContent: "center" }}>
              <button className="btn btn-primary" onClick={onImportFiles}>
                <Film size={15} /> 导入视频开始分析
              </button>
              <button className="btn" onClick={onImportFolder}>
                <FolderOpen size={15} /> 批量导入文件夹
              </button>
              <button className="btn" onClick={onGoSettings}>
                配置视觉模型
              </button>
            </div>
          </div>
        </div>
      </div>
    );
  }

  const st = statusMeta(video.status);
  const duration = video.meta?.duration || 0;
  const allTags = collectVideoTags(video);

  const handleSegChange = (idx: number, patch: Partial<DetailSegment>) => {
    setEditingSegs((prev) =>
      prev.map((s, i) => (i === idx ? { ...s, ...patch } : s))
    );
    setSegsDirty(true);
  };

  const handleAddSegment = () => {
    const start = Math.max(0, Math.round((duration * 0.25) * 10) / 10);
    const end = Math.min(duration || 30, Math.round((start + 8) * 10) / 10);
    setEditingSegs((prev) => [
      ...prev,
      {
        id: crypto.randomUUID(),
        startSec: start,
        endSec: end,
        label: `自定义细节片段 #${prev.length + 1}`,
        reason: "手动添加的高细节片段，用于二次加密抽帧精看",
        priority: "high",
        enabled: true,
      },
    ]);
    setSegsDirty(true);
  };

  const handleRemoveSegment = (idx: number) => {
    setEditingSegs((prev) => prev.filter((_, i) => i !== idx));
    setSegsDirty(true);
  };

  const handleSaveSegments = async () => {
    await onUpdateSegments(video.id, editingSegs);
    setSegsDirty(false);
  };

  const totalTokens =
    (video.overview?.usage.totalTokens || 0) +
    video.detailResults.reduce((acc, d) => acc + (d.usage.totalTokens || 0), 0) +
    (video.enriched?.usage.totalTokens || 0);

  return (
    <div className="main-area">
      {/* Top Action Header */}
      <div className="topbar">
        <div className="topbar-title-group">
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <div className="topbar-title">
              {video.overview?.title || video.filename}
            </div>
            <span className={`badge badge-${st.tone}`}>{st.label}</span>
          </div>
          <div className="topbar-sub">
            <span>{video.filename}</span>
            {video.meta && (
              <>
                <span>· {fmtClock(video.meta.duration)}</span>
                <span>
                  · {video.meta.width}×{video.meta.height}
                </span>
                <span>· {video.meta.fps.toFixed(1)}fps</span>
                <span>· {video.meta.sizeMb}MB</span>
              </>
            )}
            {totalTokens > 0 && <span>· Tokens: {totalTokens}</span>}
          </div>
        </div>

        <div className="topbar-actions">
          <button
            className="btn btn-primary"
            disabled={busy}
            onClick={() => onRunFull(video.id)}
          >
            {busy ? (
              <Loader2 size={14} className="spin" />
            ) : (
              <Play size={14} />
            )}
            {busy ? "执行中..." : "一键全流程分析"}
          </button>
          <button
            className="btn"
            title="用系统默认播放器打开原视频"
            onClick={() => api.openInOs(video.filePath)}
          >
            <ExternalLink size={14} /> 原视频
          </button>
          <button
            className="btn"
            title="打开抽帧与报告输出目录"
            onClick={() => api.openInOs(video.outputDir)}
          >
            <FolderOpen size={14} /> 输出目录
          </button>
          <button
            className="btn"
            title="复制 Markdown 报告"
            onClick={() => onCopyMarkdown(video.id)}
          >
            <Copy size={14} />
          </button>
          <button
            className="btn"
            title="导出 Markdown 报告"
            onClick={() =>
              onExportMarkdown(
                video.id,
                `${video.filename.replace(/\.[^.]+$/, "")}_report.md`
              )
            }
          >
            <Download size={14} /> 导出
          </button>
          <button
            className={`btn ${showLogs ? "btn-accent" : ""}`}
            title="查看实时运行日志"
            onClick={() => setShowLogs((v) => !v)}
          >
            <Terminal size={14} />
          </button>
        </div>
      </div>

      {/* 5-Stage Pipeline Stepper */}
      <div className="pipeline-bar">
        <button
          className={`stage-pill ${stageTab === "extract" ? "active" : ""}`}
          onClick={() => setStageTab("extract")}
        >
          <div className="stage-pill-top">
            <span>STEP 1</span>
            {video.extraction ? (
              <Check size={13} color="var(--success)" />
            ) : (
              <Grid size={13} />
            )}
          </div>
          <div className="stage-pill-title">抽帧 & 合成大图</div>
          <div className="stage-pill-sub">
            {video.extraction
              ? `${video.extraction.frames.length} 帧 / ${video.extraction.contactSheets.length} 张大图`
              : "等待抽帧"}
          </div>
        </button>

        <button
          className={`stage-pill ${stageTab === "overview" ? "active" : ""}`}
          onClick={() => setStageTab("overview")}
        >
          <div className="stage-pill-top">
            <span>STEP 2</span>
            {video.overview ? (
              <Check size={13} color="var(--success)" />
            ) : (
              <Eye size={13} />
            )}
          </div>
          <div className="stage-pill-title">模型总览描述</div>
          <div className="stage-pill-sub">
            {video.overview
              ? `${video.overview.tags.length} 标签 · ${video.overview.highlights.length} 精彩`
              : "发送大图给视觉模型"}
          </div>
        </button>

        <button
          className={`stage-pill ${stageTab === "segments" ? "active" : ""}`}
          onClick={() => setStageTab("segments")}
        >
          <div className="stage-pill-top">
            <span>STEP 3</span>
            {editingSegs.length > 0 ? (
              <Check size={13} color="var(--warn)" />
            ) : (
              <Layers size={13} />
            )}
          </div>
          <div className="stage-pill-title">挑选细节片段</div>
          <div className="stage-pill-sub">
            {editingSegs.length > 0
              ? `已选 ${editingSegs.filter((s) => s.enabled).length}/${editingSegs.length} 个片段`
              : "待总览模型挑出"}
          </div>
        </button>

        <button
          className={`stage-pill ${stageTab === "detail" ? "active" : ""}`}
          onClick={() => setStageTab("detail")}
        >
          <div className="stage-pill-top">
            <span>STEP 4</span>
            {video.detailResults.length > 0 ? (
              <Check size={13} color="var(--success)" />
            ) : (
              <ZoomIn size={13} />
            )}
          </div>
          <div className="stage-pill-title">二次抽帧 & 精看</div>
          <div className="stage-pill-sub">
            {video.detailResults.length > 0
              ? `已精看 ${video.detailResults.length} 段高清细节`
              : "放大细看重点片段"}
          </div>
        </button>

        <button
          className={`stage-pill ${stageTab === "final" ? "active" : ""}`}
          onClick={() => setStageTab("final")}
        >
          <div className="stage-pill-top">
            <span>STEP 5</span>
            {video.enriched ? (
              <Check size={13} color="var(--success)" />
            ) : (
              <Sparkles size={13} />
            )}
          </div>
          <div className="stage-pill-title">融合增强描述</div>
          <div className="stage-pill-sub">
            {video.enriched
              ? `终版报告就绪 (${allTags.length} 标签)`
              : "细节融入原描述"}
          </div>
        </button>
      </div>

      {/* Live Progress / Error Strip */}
      {(busy || video.errorMessage) && (
        <div
          className="progress-strip"
          style={
            !busy && video.errorMessage
              ? {
                  background: "var(--danger-soft)",
                  borderBottomColor: "rgba(244,63,94,0.3)",
                }
              : undefined
          }
        >
          {busy ? (
            <>
              <Loader2 size={14} className="spin" color="var(--accent)" />
              <div className="progress-bar-track">
                <div
                  className="progress-bar-fill"
                  style={{
                    width: `${Math.max(
                      8,
                      Math.round((latestProgress?.progress || 0.1) * 100)
                    )}%`,
                  }}
                />
              </div>
              <span style={{ color: "var(--text)" }}>
                {latestProgress?.message || "正在处理中..."}
              </span>
            </>
          ) : (
            <>
              <AlertTriangle size={14} color="var(--danger)" />
              <span style={{ color: "#fda4af" }}>{video.errorMessage}</span>
              <button
                className="btn btn-sm"
                style={{ marginLeft: "auto" }}
                onClick={onGoSettings}
              >
                检查模型设置
              </button>
            </>
          )}
        </div>
      )}

      {/* Main Scrollable Stage Content */}
      <div className="content-scroll">
        {/* STAGE 1: Extraction & Contact Sheets */}
        {stageTab === "extract" && (
          <>
            <div className="card">
              <div className="card-header">
                <div>
                  <div className="card-title">
                    <Grid size={16} color="var(--accent)" /> 自适应抽帧 & 总览大图
                  </div>
                  <div className="card-subtitle">
                    使用原生 Rust 抽帧器（全局 + 8×8 分块帧差、分桶保底、等稳定取帧、质量过滤）并合成带角标的总览大图
                  </div>
                </div>
                <div style={{ display: "flex", gap: 8 }}>
                  <button
                    className="btn btn-accent"
                    disabled={busy}
                    onClick={() => onRunExtract(video.id)}
                  >
                    <RefreshCw size={13} />{" "}
                    {video.extraction ? "重新抽帧并合成大图" : "开始抽帧"}
                  </button>
                  {video.extraction && (
                    <button
                      className="btn btn-primary"
                      disabled={busy}
                      onClick={() => {
                        setStageTab("overview");
                        onRunOverview(video.id);
                      }}
                    >
                      送给视觉模型总览 <ChevronRight size={14} />
                    </button>
                  )}
                </div>
              </div>

              {!video.extraction ? (
                <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                  尚未执行抽帧。点击右上角「开始抽帧」或顶部「一键全流程分析」。
                </div>
              ) : (
                <>
                  <div
                    style={{
                      display: "flex",
                      flexWrap: "wrap",
                      gap: 14,
                      marginBottom: 14,
                      fontSize: 12,
                      color: "var(--text-muted)",
                      fontFamily: "var(--font-mono)",
                    }}
                  >
                    <span>模式: {video.extraction.mode}</span>
                    <span>
                      选出: {video.extraction.frames.length} / 预算{" "}
                      {video.extraction.budget} 帧
                    </span>
                    <span>候选: {video.extraction.candidates}</span>
                    <span>采样: {video.extraction.sampleFps}fps</span>
                    <span>
                      分桶: {video.extraction.bins.length}（热{" "}
                      {video.extraction.hotBins} / 冷 {video.extraction.coldBins}
                      ）
                    </span>
                    <span>大图质量: {video.extraction.sheetQuality}</span>
                    <span>
                      耗时: {(video.extraction.elapsedMs / 1000).toFixed(1)}s
                    </span>
                  </div>

                  {/* Visual Bins Heat Bar */}
                  <div style={{ marginBottom: 16 }}>
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        fontSize: 11.5,
                        color: "var(--text-dim)",
                        marginBottom: 6,
                      }}
                    >
                      <span>时间分桶热度分布（红=高变化热段 · 蓝=普通 · 灰=静止冷段）</span>
                      <span>桶长 ≈ {video.extraction.binSec}s</span>
                    </div>
                    <div className="bins-bar">
                      {video.extraction.bins.map((b) => (
                        <div
                          key={b.idx}
                          className={`bin-seg ${b.kind}`}
                          style={{
                            flex: Math.max(0.5, b.t1 - b.t0),
                            opacity: 0.45 + b.score * 0.55,
                          }}
                          title={`桶 #${b.idx + 1} (${fmtClock(b.t0)}~${fmtClock(
                            b.t1
                          )}) · ${b.kind} · 变化分 ${b.score.toFixed(
                            2
                          )} · 分配 ${b.quota} 帧`}
                        />
                      ))}
                    </div>
                  </div>

                  {/* Contact Sheets */}
                  <div style={{ fontWeight: 600, marginBottom: 10 }}>
                    合成总览大图（共 {video.extraction.contactSheets.length}{" "}
                    张，点击放大查看）
                  </div>
                  <div className="sheets-grid">
                    {video.extraction.contactSheets.map((sp, i) => (
                      <div
                        key={sp}
                        className="sheet-card"
                        onClick={() =>
                          setLightbox({
                            src: api.assetUrl(sp),
                            caption: `总览大图 #${i + 1}`,
                            filePath: sp,
                          })
                        }
                      >
                        <img src={api.assetUrl(sp)} alt={`Contact Sheet ${i + 1}`} />
                        <div className="sheet-caption">
                          <span>总览大图 #{i + 1}</span>
                          <span>点击放大 / 查看细节</span>
                        </div>
                      </div>
                    ))}
                  </div>
                </>
              )}
            </div>

            {video.extraction && video.extraction.frames.length > 0 && (
              <div className="card">
                <div className="card-header">
                  <div className="card-title">
                    <ImageIcon size={16} color="var(--text-muted)" /> 抽出的全分辨率关键帧（
                    {video.extraction.frames.length} 张）
                  </div>
                </div>
                <div className="frames-grid">
                  {video.extraction.frames.map((f) => (
                    <div
                      key={f.index}
                      className="frame-card"
                      onClick={() =>
                        setLightbox({
                          src: api.assetUrl(f.path),
                          caption: `#${f.index} · ${f.timecode} · ${f.kind} · 变化分 ${f.score.toFixed(
                            2
                          )} · 清晰度 ${f.quality.sharpness}`,
                          filePath: f.path,
                        })
                      }
                    >
                      <img src={api.assetUrl(f.path)} loading="lazy" alt={f.filename} />
                      <div className="frame-card-info">
                        <div className="frame-card-row">
                          <span style={{ fontWeight: 600 }}>
                            #{String(f.index).padStart(2, "0")} {f.timecode}
                          </span>
                          <span
                            className={`badge badge-${
                              f.kind === "hot"
                                ? "danger"
                                : f.kind === "cold"
                                ? "muted"
                                : "info"
                            }`}
                            style={{ padding: "0 5px", fontSize: 10 }}
                          >
                            {f.kind}
                          </span>
                        </div>
                        <div
                          style={{
                            color: "var(--text-dim)",
                            fontSize: 10.5,
                            marginTop: 2,
                          }}
                        >
                          分 {f.score.toFixed(2)} · 清晰 {f.quality.sharpness}
                          {f.note ? ` · [${f.note}]` : ""}
                        </div>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            )}
          </>
        )}

        {/* STAGE 2: Pass 1 Overview */}
        {stageTab === "overview" && (
          <div className="card">
            <div className="card-header">
              <div>
                <div className="card-title">
                  <Eye size={16} color="var(--accent)" /> 第一阶段：视觉模型总览分析
                </div>
                <div className="card-subtitle">
                  将全部总览大图发送给视觉模型，生成视频总体描述、标签、时间线、精彩点与待细看片段
                </div>
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button className="btn" onClick={onGoPrompts}>
                  修改总览提示词
                </button>
                <button
                  className="btn btn-accent"
                  disabled={busy || !video.extraction}
                  onClick={() => onRunOverview(video.id)}
                >
                  <RefreshCw size={13} />{" "}
                  {video.overview ? "用当前提示词重跑总览" : "运行模型总览"}
                </button>
                {video.overview && (
                  <button
                    className="btn btn-primary"
                    disabled={busy}
                    onClick={() => setStageTab("segments")}
                  >
                    查看挑选的细节片段 <ChevronRight size={14} />
                  </button>
                )}
              </div>
            </div>

            {!video.overview ? (
              <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                {video.extraction
                  ? "总览大图已就绪，点击右上角「运行模型总览」开始视觉分析。"
                  : "请先完成第一步「抽帧 & 合成大图」。"}
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
                <div
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    gap: 8,
                    alignItems: "center",
                  }}
                >
                  <span className="badge badge-info">
                    模型: {video.overview.modelUsed}
                  </span>
                  <span className="badge badge-muted">
                    耗时 {(video.overview.elapsedMs / 1000).toFixed(1)}s
                  </span>
                  <span className="badge badge-muted">
                    Tokens {video.overview.usage.totalTokens}
                  </span>
                  {video.overview.tags.map((t) => (
                    <span key={t} className="tag-chip active">
                      #{t}
                    </span>
                  ))}
                </div>

                <div>
                  <div style={{ fontWeight: 700, marginBottom: 8 }}>
                    总体描述
                  </div>
                  <div className="prose-box">
                    {video.overview.overallSummary}
                  </div>
                </div>

                {video.overview.highlights.length > 0 && (
                  <div>
                    <div style={{ fontWeight: 700, marginBottom: 8 }}>
                      精彩片段标注（{video.overview.highlights.length}）
                    </div>
                    {video.overview.highlights.map((h, i) => (
                      <div key={i} className="timeline-item">
                        <span className="time-pill">
                          {fmtClock(h.startSec)} ~ {fmtClock(h.endSec)}
                        </span>
                        <div>
                          <strong>{h.title}</strong>：{h.reason}
                        </div>
                      </div>
                    ))}
                  </div>
                )}

                {video.overview.timeline.length > 0 && (
                  <div>
                    <div style={{ fontWeight: 700, marginBottom: 8 }}>
                      时间线脉络（{video.overview.timeline.length}）
                    </div>
                    {video.overview.timeline.map((ev, i) => (
                      <div key={i} className="timeline-item">
                        <span className="time-pill">
                          {fmtClock(ev.startSec)} ~ {fmtClock(ev.endSec)}
                        </span>
                        <div>{ev.summary}</div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {/* STAGE 3: Detail Segments Picker / Editor */}
        {stageTab === "segments" && (
          <div className="card">
            <div className="card-header">
              <div>
                <div className="card-title">
                  <Layers size={16} color="var(--warn)" /> 细节丰富片段列表（可审核 / 微调 / 手动增删）
                </div>
                <div className="card-subtitle">
                  这些片段将被送入第二阶段：高精度二次抽帧 → 视觉模型高清精看 → 将细节融入最终描述
                </div>
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  className="btn"
                  disabled={!video.overview}
                  onClick={handleAddSegment}
                >
                  <Plus size={14} /> 手动加一段
                </button>
                {segsDirty && (
                  <button className="btn btn-accent" onClick={handleSaveSegments}>
                    <Save size={14} /> 保存片段修改
                  </button>
                )}
                <button
                  className="btn btn-primary"
                  disabled={busy || !video.overview}
                  onClick={async () => {
                    if (segsDirty) await handleSaveSegments();
                    setStageTab("detail");
                    onRunDetail(video.id);
                  }}
                >
                  <ZoomIn size={14} /> 开始二次抽帧 & 细节精看
                </button>
              </div>
            </div>

            {!video.overview ? (
              <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                请先完成「模型总览描述」，模型会自动挑出细节丰富的片段。
              </div>
            ) : editingSegs.length === 0 ? (
              <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                当前没有待细看片段，可点击右上角「手动加一段」指定想放大查看的时间区间。
              </div>
            ) : (
              <div className="segment-list">
                {editingSegs.map((seg, idx) => (
                  <div
                    key={seg.id}
                    className={`segment-row ${seg.enabled ? "" : "disabled"}`}
                  >
                    <input
                      type="checkbox"
                      checked={seg.enabled}
                      style={{ marginTop: 8, accentColor: "var(--accent)" }}
                      onChange={(e) =>
                        handleSegChange(idx, { enabled: e.target.checked })
                      }
                    />
                    <div className="segment-fields">
                      <div className="field">
                        <label>片段名称</label>
                        <input
                          value={seg.label}
                          onChange={(e) =>
                            handleSegChange(idx, { label: e.target.value })
                          }
                        />
                      </div>
                      <div className="field">
                        <label>开始 (秒)</label>
                        <input
                          type="number"
                          step="0.5"
                          min="0"
                          max={duration || 99999}
                          value={seg.startSec}
                          onChange={(e) =>
                            handleSegChange(idx, {
                              startSec: Number(e.target.value) || 0,
                            })
                          }
                        />
                      </div>
                      <div className="field">
                        <label>结束 (秒)</label>
                        <input
                          type="number"
                          step="0.5"
                          min="0"
                          max={duration || 99999}
                          value={seg.endSec}
                          onChange={(e) =>
                            handleSegChange(idx, {
                              endSec: Number(e.target.value) || 0,
                            })
                          }
                        />
                      </div>
                      <div className="field">
                        <label>优先级</label>
                        <select
                          value={seg.priority}
                          onChange={(e) =>
                            handleSegChange(idx, { priority: e.target.value })
                          }
                        >
                          <option value="high">高</option>
                          <option value="medium">中</option>
                          <option value="low">低</option>
                        </select>
                      </div>
                      <div className="field segment-reason">
                        <label>
                          挑出原因（{fmtClock(seg.startSec)} ~{" "}
                          {fmtClock(seg.endSec)}，时长{" "}
                          {Math.max(0, seg.endSec - seg.startSec).toFixed(1)}s）
                        </label>
                        <input
                          value={seg.reason}
                          onChange={(e) =>
                            handleSegChange(idx, { reason: e.target.value })
                          }
                        />
                      </div>
                    </div>
                    <button
                      className="icon-btn"
                      title="删除片段"
                      onClick={() => handleRemoveSegment(idx)}
                    >
                      <Trash2 size={15} />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* STAGE 4: Pass 2 Detail Re-extraction & Deep-Dive Results */}
        {stageTab === "detail" && (
          <>
            <div className="card">
              <div className="card-header">
                <div>
                  <div className="card-title">
                    <ZoomIn size={16} color="var(--purple)" /> 第二阶段：片段高清二次抽帧 & 细节精看
                  </div>
                  <div className="card-subtitle">
                    针对每个挑出的片段执行局部密抽帧并交由视觉模型深度解读动作、文字、物体与细微画面
                  </div>
                </div>
                <div style={{ display: "flex", gap: 8 }}>
                  <button
                    className="btn btn-accent"
                    disabled={busy || !video.overview}
                    onClick={() => onRunDetail(video.id)}
                  >
                    <RefreshCw size={13} /> 重跑二次抽帧与细节融合
                  </button>
                  {video.enriched && (
                    <button
                      className="btn btn-primary"
                      onClick={() => setStageTab("final")}
                    >
                      查看最终融合描述 <ChevronRight size={14} />
                    </button>
                  )}
                </div>
              </div>

              {video.detailResults.length === 0 && (
                <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                  尚未运行第二阶段细节精看。请先完成总览分析，然后点击「重跑二次抽帧与细节融合」或「一键全流程分析」。
                </div>
              )}
            </div>

            {video.detailResults.map((d, idx) => (
              <div key={d.segmentId + idx} className="card">
                <div className="card-header">
                  <div>
                    <div className="card-title">
                      <span className="badge badge-active">片段 #{idx + 1}</span>
                      <span>{d.label}</span>
                      <span className="time-pill">
                        {fmtClock(d.startSec)} ~ {fmtClock(d.endSec)}
                      </span>
                    </div>
                    <div className="card-subtitle" style={{ marginTop: 4 }}>
                      挑出原因：{d.reason}（实际抽帧范围{" "}
                      {fmtClock(d.paddedStartSec)}~{fmtClock(d.paddedEndSec)} ·{" "}
                      {d.frames.length} 帧 · {d.modelUsed} ·{" "}
                      {(d.elapsedMs / 1000).toFixed(1)}s）
                    </div>
                  </div>
                </div>

                {d.contactSheets.length > 0 && (
                  <div className="sheets-grid" style={{ marginBottom: 14 }}>
                    {d.contactSheets.map((sp, si) => (
                      <div
                        key={sp}
                        className="sheet-card"
                        onClick={() =>
                          setLightbox({
                            src: api.assetUrl(sp),
                            caption: `${d.label} · 高清细节拼图 #${si + 1}`,
                            filePath: sp,
                          })
                        }
                      >
                        <img src={api.assetUrl(sp)} alt="Detail sheet" />
                        <div className="sheet-caption">
                          <span>高清细节拼图 #{si + 1}</span>
                          <span>点击放大</span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}

                <div className="prose-box" style={{ marginBottom: 12 }}>
                  {d.detailedDescription}
                </div>

                {d.keyDetails.length > 0 && (
                  <div style={{ marginBottom: 10 }}>
                    <div
                      style={{
                        fontSize: 12,
                        fontWeight: 700,
                        color: "var(--accent-hover)",
                        marginBottom: 4,
                      }}
                    >
                      捕捉到的关键细节：
                    </div>
                    <ul style={{ margin: 0, paddingLeft: 18 }}>
                      {d.keyDetails.map((item, ki) => (
                        <li key={ki}>{item}</li>
                      ))}
                    </ul>
                  </div>
                )}

                {d.visibleText.length > 0 && (
                  <div
                    style={{
                      display: "flex",
                      flexWrap: "wrap",
                      gap: 6,
                      marginBottom: 8,
                    }}
                  >
                    <span style={{ fontSize: 12, color: "var(--warn)" }}>
                      画面文字：
                    </span>
                    {d.visibleText.map((txt, ti) => (
                      <span key={ti} className="badge badge-warn">
                        {txt}
                      </span>
                    ))}
                  </div>
                )}

                {d.objectsAndSubjects.length > 0 && (
                  <div
                    style={{
                      display: "flex",
                      flexWrap: "wrap",
                      gap: 6,
                      marginBottom: 10,
                    }}
                  >
                    <span style={{ fontSize: 12, color: "var(--text-muted)" }}>
                      细看主体/物体：
                    </span>
                    {d.objectsAndSubjects.map((o, oi) => (
                      <span key={oi} className="mini-tag">
                        {o}
                      </span>
                    ))}
                  </div>
                )}

                <details style={{ marginTop: 8 }}>
                  <summary
                    style={{
                      cursor: "pointer",
                      fontSize: 12,
                      color: "var(--text-muted)",
                    }}
                  >
                    展开该段二次抽取的高清单帧（{d.frames.length} 张）
                  </summary>
                  <div className="frames-grid" style={{ marginTop: 10 }}>
                    {d.frames.map((f) => (
                      <div
                        key={f.index}
                        className="frame-card"
                        onClick={() =>
                          setLightbox({
                            src: api.assetUrl(f.path),
                            caption: `${d.label} · #${f.index} · ${f.timecode}`,
                            filePath: f.path,
                          })
                        }
                      >
                        <img src={api.assetUrl(f.path)} loading="lazy" alt={f.filename} />
                        <div className="frame-card-info">
                          <div className="frame-card-row">
                            <span>#{f.index} {f.timecode}</span>
                            <span>清晰 {f.quality.sharpness}</span>
                          </div>
                        </div>
                      </div>
                    ))}
                  </div>
                </details>
              </div>
            ))}
          </>
        )}

        {/* STAGE 5: Final Enriched Description (Before vs After) */}
        {stageTab === "final" && (
          <div className="card">
            <div className="card-header">
              <div>
                <div className="card-title">
                  <Sparkles size={16} color="var(--success)" /> 终版视频描述（融合二阶段细节增强）
                </div>
                <div className="card-subtitle">
                  在原总览描述的基础上，融合了高清二次抽帧精看得到的动作、文字、物体与亮点细节
                </div>
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  className={`btn btn-sm ${
                    compareMode === "compare" ? "btn-accent" : ""
                  }`}
                  onClick={() => setCompareMode("compare")}
                >
                  前后对比视图
                </button>
                <button
                  className={`btn btn-sm ${
                    compareMode === "merged" ? "btn-accent" : ""
                  }`}
                  onClick={() => setCompareMode("merged")}
                >
                  纯终版视图
                </button>
                <button
                  className="btn btn-sm"
                  onClick={() => onCopyMarkdown(video.id)}
                >
                  <Copy size={13} /> 复制 Markdown
                </button>
              </div>
            </div>

            {!video.enriched ? (
              <div style={{ color: "var(--text-muted)", padding: "12px 0" }}>
                尚未生成终版融合描述。请运行「一键全流程分析」或完成第四步「二次抽帧 & 精看」。
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {allTags.map((t) => (
                    <span key={t} className="tag-chip active">
                      #{t}
                    </span>
                  ))}
                </div>

                {compareMode === "compare" && video.overview ? (
                  <div className="compare-grid">
                    <div>
                      <div
                        style={{
                          fontWeight: 700,
                          marginBottom: 8,
                          color: "var(--text-muted)",
                        }}
                      >
                        第一阶段：初始总览描述（看大图）
                      </div>
                      <div className="prose-box">
                        {video.overview.overallSummary}
                      </div>
                    </div>
                    <div>
                      <div
                        style={{
                          fontWeight: 700,
                          marginBottom: 8,
                          color: "var(--success)",
                        }}
                      >
                        最终版：增补局部高清细节后的增强描述
                      </div>
                      <div
                        className="prose-box"
                        style={{ borderColor: "rgba(16,185,129,0.4)" }}
                      >
                        {video.enriched.enrichedSummary}
                      </div>
                    </div>
                  </div>
                ) : (
                  <div
                    className="prose-box"
                    style={{ borderColor: "rgba(16,185,129,0.4)" }}
                  >
                    {video.enriched.enrichedSummary}
                  </div>
                )}

                {video.enriched.keyTakeaways.length > 0 && (
                  <div>
                    <div style={{ fontWeight: 700, marginBottom: 8 }}>
                      核心亮点与检索要点
                    </div>
                    <ul style={{ margin: 0, paddingLeft: 20 }}>
                      {video.enriched.keyTakeaways.map((k, i) => (
                        <li key={i} style={{ marginBottom: 4 }}>
                          {k}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Collapsible Live Log Drawer */}
      {showLogs && (
        <div className="log-box">
          {logs.length === 0 ? (
            <div style={{ color: "var(--text-dim)" }}>暂无运行日志</div>
          ) : (
            logs.map((l, i) => (
              <div key={i} className={`log-line ${l.level}`}>
                <span style={{ color: "var(--text-dim)", flexShrink: 0 }}>
                  [{l.stage}]
                </span>
                <span>{l.message}</span>
              </div>
            ))
          )}
        </div>
      )}

      {/* Fullscreen Image Lightbox */}
      {lightbox && (
        <div className="lightbox" onClick={() => setLightbox(null)}>
          <img
            src={lightbox.src}
            alt={lightbox.caption}
            onClick={(e) => e.stopPropagation()}
          />
          <div className="lightbox-bar" onClick={(e) => e.stopPropagation()}>
            <span>{lightbox.caption}</span>
            <button
              className="btn btn-sm"
              onClick={() => api.openInOs(lightbox.filePath)}
            >
              <ExternalLink size={13} /> 用系统看图打开原图
            </button>
            <button
              className="btn btn-sm"
              onClick={() => setLightbox(null)}
            >
              <X size={13} /> 关闭
            </button>
          </div>
        </div>
      )}
    </div>
  );
};

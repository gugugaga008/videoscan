import React, { useState } from "react";
import {
  CheckCircle2,
  Cpu,
  FolderOpen,
  PlugZap,
  Save,
  Sliders,
  ZoomIn,
} from "lucide-react";
import { api } from "../api";
import {
  PROVIDER_PRESETS,
  type AppSettings,
  type ModelEndpoint,
  type ToolStatus,
} from "../types";

interface SettingsPanelProps {
  settings: AppSettings;
  toolStatus: ToolStatus | null;
  onSave: (next: AppSettings) => Promise<void>;
}

export const SettingsPanel: React.FC<SettingsPanelProps> = ({
  settings,
  toolStatus,
  onSave,
}) => {
  const [form, setForm] = useState<AppSettings>(settings);
  const [saving, setSaving] = useState(false);
  const [testingOverview, setTestingOverview] = useState(false);
  const [testingDetail, setTestingDetail] = useState(false);
  const [testMsg, setTestMsg] = useState<{ ok: boolean; text: string } | null>(
    null
  );

  const updateOverviewModel = (patch: Partial<ModelEndpoint>) => {
    setForm((prev) => ({
      ...prev,
      overviewModel: { ...prev.overviewModel, ...patch },
    }));
  };

  const updateDetailModel = (patch: Partial<ModelEndpoint>) => {
    setForm((prev) => ({
      ...prev,
      detailModel: { ...prev.detailModel, ...patch },
    }));
  };

  const handleTest = async (which: "overview" | "detail") => {
    const ep = which === "overview" ? form.overviewModel : form.detailModel;
    if (which === "overview") setTestingOverview(true);
    else setTestingDetail(true);
    setTestMsg(null);
    try {
      const msg = await api.testModelConnection(ep);
      setTestMsg({ ok: true, text: msg });
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setTestingOverview(false);
      setTestingDetail(false);
    }
  };

  const handlePickWorkspace = async () => {
    const dir = await api.pickFolder("选择分析结果输出根目录");
    if (dir) {
      setForm((prev) => ({ ...prev, workspaceDir: dir }));
    }
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSave(form);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="main-area">
      <div className="topbar">
        <div className="topbar-title-group">
          <div className="topbar-title">模型与工作流参数设置</div>
          <div className="topbar-sub">
            配置视觉大模型接口、自适应抽帧器参数与二阶段高清细看策略
          </div>
        </div>
        <div className="topbar-actions">
          <button
            className="btn btn-primary"
            disabled={saving}
            onClick={handleSave}
          >
            <Save size={14} /> {saving ? "保存中..." : "保存全部设置"}
          </button>
        </div>
      </div>

      <div className="content-scroll">
        {/* Vision Model Settings */}
        <div className="card">
          <div className="card-header">
            <div className="card-title">
              <Cpu size={16} color="var(--accent)" /> 视觉大模型配置（第一阶段：总览大图）
            </div>
            <button
              className="btn btn-accent btn-sm"
              disabled={testingOverview}
              onClick={() => handleTest("overview")}
            >
              <PlugZap size={13} />{" "}
              {testingOverview ? "测试中..." : "测试连接"}
            </button>
          </div>

          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              gap: 6,
              marginBottom: 14,
            }}
          >
            <span
              style={{
                fontSize: 12,
                color: "var(--text-dim)",
                alignSelf: "center",
              }}
            >
              快捷预设：
            </span>
            {PROVIDER_PRESETS.map((p) => (
              <button
                key={p.name}
                type="button"
                className="tag-chip"
                title={p.hint}
                onClick={() =>
                  updateOverviewModel({
                    providerName: p.name,
                    baseUrl: p.baseUrl,
                    model: p.defaultModel || form.overviewModel.model,
                  })
                }
              >
                {p.name}
              </button>
            ))}
          </div>

          <div className="form-grid">
            <div className="field">
              <label>API Base URL（OpenAI 兼容）</label>
              <input
                value={form.overviewModel.baseUrl}
                onChange={(e) =>
                  updateOverviewModel({ baseUrl: e.target.value })
                }
                placeholder="https://dashscope.aliyuncs.com/compatible-mode/v1"
              />
            </div>
            <div className="field">
              <label>模型名称 (Model ID)</label>
              <input
                value={form.overviewModel.model}
                onChange={(e) => updateOverviewModel({ model: e.target.value })}
                placeholder="qwen-vl-max / gpt-4o-mini / google/gemini-2.5-flash"
              />
            </div>
            <div className="field">
              <label>API Key（本地 Ollama 可留空）</label>
              <input
                type="password"
                value={form.overviewModel.apiKey}
                onChange={(e) =>
                  updateOverviewModel({ apiKey: e.target.value })
                }
                placeholder="sk-..."
              />
            </div>
            <div className="form-grid-3">
              <div className="field">
                <label>图像清晰度</label>
                <select
                  value={form.overviewModel.imageDetail}
                  onChange={(e) =>
                    updateOverviewModel({ imageDetail: e.target.value })
                  }
                >
                  <option value="high">high（高清晰）</option>
                  <option value="auto">auto（自动）</option>
                  <option value="low">low（省 token）</option>
                </select>
              </div>
              <div className="field">
                <label>Temperature</label>
                <input
                  type="number"
                  step="0.1"
                  min="0"
                  max="1.5"
                  value={form.overviewModel.temperature}
                  onChange={(e) =>
                    updateOverviewModel({
                      temperature: Number(e.target.value) || 0.3,
                    })
                  }
                />
              </div>
              <div className="field">
                <label>Max Tokens</label>
                <input
                  type="number"
                  step="256"
                  min="512"
                  max="32768"
                  value={form.overviewModel.maxTokens}
                  onChange={(e) =>
                    updateOverviewModel({
                      maxTokens: Number(e.target.value) || 4096,
                    })
                  }
                />
              </div>
            </div>
          </div>

          {testMsg && (
            <div
              style={{
                marginTop: 12,
                padding: "8px 12px",
                borderRadius: 8,
                fontSize: 12.5,
                background: testMsg.ok
                  ? "var(--success-soft)"
                  : "var(--danger-soft)",
                color: testMsg.ok ? "var(--success)" : "#fda4af",
              }}
            >
              {testMsg.text}
            </div>
          )}

          <div
            style={{
              marginTop: 16,
              paddingTop: 14,
              borderTop: "1px solid var(--border)",
            }}
          >
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
              }}
            >
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={form.useSeparateDetailModel}
                  onChange={(e) =>
                    setForm({
                      ...form,
                      useSeparateDetailModel: e.target.checked,
                    })
                  }
                />
                <span>
                  第二阶段「细节精看」使用独立模型（例如：总览用便宜快速的模型，细看用更强的旗舰视觉模型）
                </span>
              </label>
              {form.useSeparateDetailModel && (
                <button
                  className="btn btn-accent btn-sm"
                  disabled={testingDetail}
                  onClick={() => handleTest("detail")}
                >
                  <PlugZap size={13} />{" "}
                  {testingDetail ? "测试中..." : "测试细节模型"}
                </button>
              )}
            </div>

            {form.useSeparateDetailModel && (
              <div className="form-grid" style={{ marginTop: 12 }}>
                <div className="field">
                  <label>细节模型 Base URL</label>
                  <input
                    value={form.detailModel.baseUrl}
                    onChange={(e) =>
                      updateDetailModel({ baseUrl: e.target.value })
                    }
                  />
                </div>
                <div className="field">
                  <label>细节模型名称</label>
                  <input
                    value={form.detailModel.model}
                    onChange={(e) =>
                      updateDetailModel({ model: e.target.value })
                    }
                  />
                </div>
                <div className="field">
                  <label>细节模型 API Key</label>
                  <input
                    type="password"
                    value={form.detailModel.apiKey}
                    onChange={(e) =>
                      updateDetailModel({ apiKey: e.target.value })
                    }
                  />
                </div>
                <div className="field">
                  <label>细节图像清晰度</label>
                  <select
                    value={form.detailModel.imageDetail}
                    onChange={(e) =>
                      updateDetailModel({ imageDetail: e.target.value })
                    }
                  >
                    <option value="high">high（推荐）</option>
                    <option value="auto">auto</option>
                    <option value="low">low</option>
                  </select>
                </div>
              </div>
            )}
          </div>
        </div>

        {/* Adaptive Frame Picker Settings */}
        <div className="card">
          <div className="card-header">
            <div className="card-title">
              <Sliders size={16} color="var(--warn)" /> 第一阶段：自适应抽帧器 &
              合成大图参数
            </div>
            <span className="card-subtitle">
              原生 Rust 移植自 frame_picker（全局 + 8×8 分块帧差、分桶保底、等稳定取帧、质量过滤）
            </span>
          </div>

          <div className="form-grid-3">
            <div className="field">
              <label>预算模式</label>
              <select
                value={form.picker.mode}
                onChange={(e) => {
                  const m = e.target.value;
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      mode: m,
                      sheetQuality:
                        m === "precise" ? 100 : m === "economy" ? 70 : form.picker.sheetQuality,
                    },
                  });
                }}
              >
                <option value="economy">经济模式（每秒约 1 帧）</option>
                <option value="precise">精确模式（每秒约 2 帧）</option>
                <option value="custom">自定义总张数</option>
              </select>
            </div>
            <div className="field">
              <label>自定义总帧数（自定义模式生效）</label>
              <input
                type="number"
                min="1"
                max="5000"
                disabled={form.picker.mode !== "custom"}
                value={form.picker.customBudget ?? 25}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      customBudget: Number(e.target.value) || 25,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>自动模式帧数上限保护（0=不限制）</label>
              <input
                type="number"
                min="0"
                max="5000"
                value={form.picker.maxBudgetCap}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      maxBudgetCap: Number(e.target.value) || 0,
                    },
                  })
                }
              />
              <span className="field-hint">防止 1 小时超长视频一次爆出数千帧</span>
            </div>

            <div className="field">
              <label>打分采样率 (fps)</label>
              <input
                type="number"
                step="0.5"
                min="0.5"
                max="15"
                value={form.picker.sampleFps}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      sampleFps: Number(e.target.value) || 5.0,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>变化后稳定等待 (秒)</label>
              <input
                type="number"
                step="0.2"
                min="0"
                max="5"
                value={form.picker.settleS}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      settleS: Number(e.target.value) || 1.0,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>时间分桶长度 (秒，0=自动)</label>
              <input
                type="number"
                step="1"
                min="0"
                max="120"
                value={form.picker.binSec}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      binSec: Number(e.target.value) || 0,
                    },
                  })
                }
              />
            </div>

            <div className="field">
              <label>总览大图网格列数 (1~5)</label>
              <input
                type="number"
                min="1"
                max="5"
                value={form.picker.sheetCols}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      sheetCols: Number(e.target.value) || 5,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>每张大图最大行数 (1~6)</label>
              <input
                type="number"
                min="1"
                max="6"
                value={form.picker.sheetRows}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      sheetRows: Number(e.target.value) || 5,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>总览大图 JPEG 质量 (10~100)</label>
              <input
                type="number"
                min="10"
                max="100"
                value={
                  form.picker.sheetQuality ??
                  (form.picker.mode === "precise" ? 100 : 70)
                }
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: {
                      ...form.picker,
                      sheetQuality: Number(e.target.value) || 70,
                    },
                  })
                }
              />
            </div>
          </div>

          <div
            style={{
              marginTop: 14,
              display: "flex",
              flexWrap: "wrap",
              gap: 20,
              alignItems: "center",
            }}
          >
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={form.picker.dedupEnabled}
                onChange={(e) =>
                  setForm({
                    ...form,
                    picker: { ...form.picker, dedupEnabled: e.target.checked },
                  })
                }
              />
              <span>开启视觉去重（默认关闭）</span>
            </label>
            {form.picker.dedupEnabled && (
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ fontSize: 12, color: "var(--text-muted)" }}>
                  相似度阈值：
                </span>
                <input
                  type="number"
                  step="0.01"
                  min="0.8"
                  max="0.999"
                  style={{
                    width: 84,
                    padding: "4px 8px",
                    background: "var(--bg-input)",
                    border: "1px solid var(--border)",
                    color: "var(--text)",
                    borderRadius: 6,
                  }}
                  value={form.picker.dedupThreshold}
                  onChange={(e) =>
                    setForm({
                      ...form,
                      picker: {
                        ...form.picker,
                        dedupThreshold: Number(e.target.value) || 0.98,
                      },
                    })
                  }
                />
              </div>
            )}
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <span style={{ fontSize: 12, color: "var(--text-muted)" }}>
                单次总览最多发送大图数（0=全部发送）：
              </span>
              <input
                type="number"
                min="0"
                max="50"
                style={{
                  width: 72,
                  padding: "4px 8px",
                  background: "var(--bg-input)",
                  border: "1px solid var(--border)",
                  color: "var(--text)",
                  borderRadius: 6,
                }}
                value={form.maxOverviewSheetsPerCall}
                onChange={(e) =>
                  setForm({
                    ...form,
                    maxOverviewSheetsPerCall: Number(e.target.value) || 0,
                  })
                }
              />
            </div>
          </div>
        </div>

        {/* Pass 2 Detail Re-Extraction Settings */}
        <div className="card">
          <div className="card-header">
            <div className="card-title">
              <ZoomIn size={16} color="var(--purple)" /> 第二阶段：细节片段二次抽帧 &
              精看设置
            </div>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={form.autoRunDetailPass}
                onChange={(e) =>
                  setForm({ ...form, autoRunDetailPass: e.target.checked })
                }
              />
              <span>一键全流程时自动串联进入二阶段细看与融合</span>
            </label>
          </div>

          <div className="form-grid-3">
            <div className="field">
              <label>发送给细节模型的方式</label>
              <select
                value={form.detailExtraction.sendMode}
                onChange={(e) =>
                  setForm({
                    ...form,
                    detailExtraction: {
                      ...form.detailExtraction,
                      sendMode: e.target.value,
                    },
                  })
                }
              >
                <option value="sheet">高清细节拼图（推荐 · 省 token）</option>
                <option value="individual">
                  逐张高清单帧发送（极清文字/微小细节）
                </option>
              </select>
            </div>
            <div className="field">
              <label>最多精看片段数</label>
              <input
                type="number"
                min="1"
                max="20"
                value={form.detailExtraction.maxSegments}
                onChange={(e) =>
                  setForm({
                    ...form,
                    detailExtraction: {
                      ...form.detailExtraction,
                      maxSegments: Number(e.target.value) || 6,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>片段前后扩展缓冲 (秒)</label>
              <input
                type="number"
                step="0.5"
                min="0"
                max="10"
                value={form.detailExtraction.paddingSec}
                onChange={(e) =>
                  setForm({
                    ...form,
                    detailExtraction: {
                      ...form.detailExtraction,
                      paddingSec: Number(e.target.value) || 1.0,
                    },
                  })
                }
              />
            </div>

            <div className="field">
              <label>片段密抽目标帧率 (fps)</label>
              <input
                type="number"
                step="0.5"
                min="0.5"
                max="8"
                value={form.detailExtraction.targetFps}
                onChange={(e) =>
                  setForm({
                    ...form,
                    detailExtraction: {
                      ...form.detailExtraction,
                      targetFps: Number(e.target.value) || 2.0,
                    },
                  })
                }
              />
            </div>
            <div className="field">
              <label>每段最少 / 最多抽取帧数</label>
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                <input
                  type="number"
                  min="2"
                  max="20"
                  value={form.detailExtraction.minFramesPerSegment}
                  onChange={(e) =>
                    setForm({
                      ...form,
                      detailExtraction: {
                        ...form.detailExtraction,
                        minFramesPerSegment: Number(e.target.value) || 4,
                      },
                    })
                  }
                />
                <input
                  type="number"
                  min="4"
                  max="32"
                  value={form.detailExtraction.maxFramesPerSegment}
                  onChange={(e) =>
                    setForm({
                      ...form,
                      detailExtraction: {
                        ...form.detailExtraction,
                        maxFramesPerSegment: Number(e.target.value) || 16,
                      },
                    })
                  }
                />
              </div>
            </div>
            <div className="field">
              <label>细节拼图每格宽度 (px)</label>
              <input
                type="number"
                step="80"
                min="360"
                max="1024"
                value={form.detailExtraction.detailSheetCellWidth}
                onChange={(e) =>
                  setForm({
                    ...form,
                    detailExtraction: {
                      ...form.detailExtraction,
                      detailSheetCellWidth: Number(e.target.value) || 640,
                    },
                  })
                }
              />
            </div>
          </div>
        </div>

        {/* Workspace & Binaries */}
        <div className="card">
          <div className="card-header">
            <div className="card-title">
              <CheckCircle2 size={16} color="var(--success)" /> 工作区与 FFmpeg
              环境
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label>输出产物根目录（抽帧、大图、报告保存位置）</label>
              <div style={{ display: "flex", gap: 8 }}>
                <input
                  value={form.workspaceDir}
                  onChange={(e) =>
                    setForm({ ...form, workspaceDir: e.target.value })
                  }
                />
                <button className="btn" onClick={handlePickWorkspace}>
                  <FolderOpen size={14} /> 选择
                </button>
              </div>
            </div>
            <div className="field">
              <label>
                FFmpeg 路径（留空自动检测，当前：
                {toolStatus?.ffmpegFound ? "已找到" : "未找到"}）
              </label>
              <input
                value={form.ffmpegPath}
                onChange={(e) =>
                  setForm({ ...form, ffmpegPath: e.target.value })
                }
                placeholder={toolStatus?.ffmpegPath || "自动从 PATH 查找 ffmpeg"}
              />
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};

import React, { useState } from "react";
import { RotateCcw, Save, Sparkles, Wand2 } from "lucide-react";
import type { AppSettings, PromptConfig, PromptPreset } from "../types";

interface PromptStudioProps {
  settings: AppSettings;
  presets: PromptPreset[];
  onSave: (next: AppSettings) => Promise<void>;
}

const OVERVIEW_VARS = [
  "{{filename}}",
  "{{duration_str}}",
  "{{duration_sec}}",
  "{{frame_count}}",
  "{{sheet_count}}",
  "{{frame_index_table}}",
];

const DETAIL_VARS = [
  "{{overview_summary}}",
  "{{segment_label}}",
  "{{segment_start_str}}",
  "{{segment_end_str}}",
  "{{segment_start_sec}}",
  "{{segment_end_sec}}",
  "{{segment_reason}}",
  "{{detail_frame_table}}",
];

const MERGE_VARS = [
  "{{filename}}",
  "{{duration_str}}",
  "{{overview_summary}}",
  "{{tags}}",
  "{{detail_findings}}",
];

export const PromptStudio: React.FC<PromptStudioProps> = ({
  settings,
  presets,
  onSave,
}) => {
  const [prompts, setPrompts] = useState<PromptConfig>(settings.prompts);
  const [stageTab, setStageTab] = useState<"overview" | "detail" | "merge">(
    "overview"
  );
  const [saving, setSaving] = useState(false);

  const applyPreset = (p: PromptPreset) => {
    setPrompts((prev) => ({
      ...prev,
      activePresetId: p.id,
      overviewSystemPrompt: p.overviewSystemPrompt,
      overviewUserPrompt: p.overviewUserPrompt,
      detailSystemPrompt: p.detailSystemPrompt,
      detailUserPrompt: p.detailUserPrompt,
      mergeSystemPrompt: p.mergeSystemPrompt,
      mergeUserPrompt: p.mergeUserPrompt,
    }));
  };

  const resetCurrentPreset = () => {
    const found =
      presets.find((p) => p.id === prompts.activePresetId) || presets[0];
    if (found) applyPreset(found);
  };

  const appendVar = (
    field: "overviewUserPrompt" | "detailUserPrompt" | "mergeUserPrompt",
    token: string
  ) => {
    setPrompts((prev) => ({ ...prev, [field]: `${prev[field]}\n${token}` }));
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSave({ ...settings, prompts });
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="main-area">
      <div className="topbar">
        <div className="topbar-title-group">
          <div className="topbar-title">提示词工坊 · Prompt Studio</div>
          <div className="topbar-sub">
            自由定制「总览分析」「细节精看」「融合增强」三阶段提示词与输出要求
          </div>
        </div>
        <div className="topbar-actions">
          <button className="btn" onClick={resetCurrentPreset}>
            <RotateCcw size={14} /> 恢复当前预设默认
          </button>
          <button
            className="btn btn-primary"
            disabled={saving}
            onClick={handleSave}
          >
            <Save size={14} /> {saving ? "保存中..." : "保存提示词配置"}
          </button>
        </div>
      </div>

      <div className="content-scroll">
        <div className="card">
          <div className="card-header">
            <div className="card-title">
              <Sparkles size={16} color="var(--accent)" /> 场景预设模板
            </div>
            <span className="card-subtitle">
              点击预设一键套用三阶段提示词，套用后仍可自由微调
            </span>
          </div>
          <div className="preset-grid">
            {presets.map((p) => (
              <div
                key={p.id}
                className={`preset-card ${
                  prompts.activePresetId === p.id ? "active" : ""
                }`}
                onClick={() => applyPreset(p)}
              >
                <div style={{ fontWeight: 700, marginBottom: 4 }}>{p.name}</div>
                <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                  {p.description}
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="card">
          <div className="card-header">
            <div style={{ display: "flex", gap: 8 }}>
              <button
                className={`btn ${
                  stageTab === "overview" ? "btn-accent" : ""
                }`}
                onClick={() => setStageTab("overview")}
              >
                <Wand2 size={14} /> 阶段 1：总览大图提示词
              </button>
              <button
                className={`btn ${stageTab === "detail" ? "btn-accent" : ""}`}
                onClick={() => setStageTab("detail")}
              >
                阶段 2：细节片段精看提示词
              </button>
              <button
                className={`btn ${stageTab === "merge" ? "btn-accent" : ""}`}
                onClick={() => setStageTab("merge")}
              >
                阶段 3：描述融合增强提示词
              </button>
            </div>
          </div>

          {stageTab === "overview" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div className="field">
                <label>System Prompt（总览角色设定与原则）</label>
                <textarea
                  rows={4}
                  value={prompts.overviewSystemPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      overviewSystemPrompt: e.target.value,
                    })
                  }
                />
              </div>
              <div className="field">
                <label>
                  User Prompt（总览任务要求、JSON 结构与挑选细节片段的标准）
                </label>
                <div className="var-chips">
                  <span style={{ fontSize: 11.5, color: "var(--text-dim)" }}>
                    可用变量（点击插入）：
                  </span>
                  {OVERVIEW_VARS.map((tok) => (
                    <button
                      type="button"
                      key={tok}
                      className="var-chip"
                      onClick={() => appendVar("overviewUserPrompt", tok)}
                    >
                      {tok}
                    </button>
                  ))}
                </div>
                <textarea
                  rows={18}
                  value={prompts.overviewUserPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      overviewUserPrompt: e.target.value,
                    })
                  }
                />
                <span className="field-hint">
                  提示：保留 JSON 中的 <code>detail_segments</code> 字段（含{" "}
                  <code>start_sec</code> / <code>end_sec</code> /{" "}
                  <code>label</code> / <code>reason</code>
                  ），系统会自动解析并驱动二次抽帧！你也可以在这里加特定关注点（如“重点找出人物出现和文字画面”）。
                </span>
              </div>
            </div>
          )}

          {stageTab === "detail" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div className="field">
                <label>System Prompt（局部细节精看角色设定）</label>
                <textarea
                  rows={4}
                  value={prompts.detailSystemPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      detailSystemPrompt: e.target.value,
                    })
                  }
                />
              </div>
              <div className="field">
                <label>User Prompt（二次抽帧高清细看要求）</label>
                <div className="var-chips">
                  <span style={{ fontSize: 11.5, color: "var(--text-dim)" }}>
                    可用变量（点击插入）：
                  </span>
                  {DETAIL_VARS.map((tok) => (
                    <button
                      type="button"
                      key={tok}
                      className="var-chip"
                      onClick={() => appendVar("detailUserPrompt", tok)}
                    >
                      {tok}
                    </button>
                  ))}
                </div>
                <textarea
                  rows={16}
                  value={prompts.detailUserPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      detailUserPrompt: e.target.value,
                    })
                  }
                />
              </div>
            </div>
          )}

          {stageTab === "merge" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={prompts.useLlmMerge}
                  onChange={(e) =>
                    setPrompts({ ...prompts, useLlmMerge: e.target.checked })
                  }
                />
                <span>
                  启用模型润色融合（开启后会调用一次纯文本模型，把各片段细节自然写进原总览描述中；关闭则零额外
                  token 直接结构化拼接）
                </span>
              </label>

              <div className="field">
                <label>System Prompt（终版报告融合编辑设定）</label>
                <textarea
                  rows={4}
                  disabled={!prompts.useLlmMerge}
                  value={prompts.mergeSystemPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      mergeSystemPrompt: e.target.value,
                    })
                  }
                />
              </div>
              <div className="field">
                <label>User Prompt（将细节增补到原总体描述的要求）</label>
                <div className="var-chips">
                  <span style={{ fontSize: 11.5, color: "var(--text-dim)" }}>
                    可用变量（点击插入）：
                  </span>
                  {MERGE_VARS.map((tok) => (
                    <button
                      type="button"
                      key={tok}
                      className="var-chip"
                      onClick={() => appendVar("mergeUserPrompt", tok)}
                    >
                      {tok}
                    </button>
                  ))}
                </div>
                <textarea
                  rows={14}
                  disabled={!prompts.useLlmMerge}
                  value={prompts.mergeUserPrompt}
                  onChange={(e) =>
                    setPrompts({
                      ...prompts,
                      mergeUserPrompt: e.target.value,
                    })
                  }
                />
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

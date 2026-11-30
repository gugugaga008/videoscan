use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoMeta {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub codec: String,
    pub size_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerConfig {
    /// "economy" (~1 frame/s), "precise" (~2 frames/s), or "custom"
    pub mode: String,
    /// Used when mode == "custom"
    pub custom_budget: Option<usize>,
    /// Max frames cap even in auto mode (optional safety guard for very long videos, 0 = no cap)
    pub max_budget_cap: usize,
    pub sample_fps: f64,
    pub max_samples: usize,
    pub bin_sec: f64,
    pub settle_s: f64,
    pub settle_ratio: f64,
    pub oversample: f64,
    pub dedup_enabled: bool,
    pub dedup_threshold: f64,
    pub max_share: f64,
    pub min_sharpness: f64,
    pub min_luma: f64,
    pub max_luma: f64,
    pub min_contrast: f64,
    /// Contact sheet grid columns (1..=5)
    pub sheet_cols: usize,
    /// Contact sheet max rows per image (1..=6)
    pub sheet_rows: usize,
    /// Cell width in pixels for overview sheets
    pub sheet_cell_width: u32,
    /// JPEG quality 10..=100 (None => economy 70, precise 100)
    pub sheet_quality: Option<u8>,
}

impl Default for PickerConfig {
    fn default() -> Self {
        Self {
            mode: "economy".to_string(),
            custom_budget: Some(25),
            max_budget_cap: 150,
            sample_fps: 5.0,
            max_samples: 72000,
            bin_sec: 0.0,
            settle_s: 1.0,
            settle_ratio: 0.55,
            oversample: 2.0,
            dedup_enabled: false,
            dedup_threshold: 0.98,
            max_share: 0.30,
            min_sharpness: 12.0,
            min_luma: 14.0,
            max_luma: 242.0,
            min_contrast: 5.0,
            sheet_cols: 5,
            sheet_rows: 5,
            sheet_cell_width: 480,
            sheet_quality: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailExtractionConfig {
    /// Extra seconds padded before/after each selected detail segment
    pub padding_sec: f64,
    /// Target frames per second inside detail segments (used when adaptive)
    pub target_fps: f64,
    /// Min frames per detail segment
    pub min_frames_per_segment: usize,
    /// Max frames per detail segment
    pub max_frames_per_segment: usize,
    /// Max number of segments to deep-dive automatically
    pub max_segments: usize,
    /// "sheet" (high-res detail contact sheet) or "individual" (send individual high-res frames)
    pub send_mode: String,
    /// Cell width when send_mode == "sheet"
    pub detail_sheet_cell_width: u32,
    /// Columns for detail contact sheet
    pub detail_sheet_cols: usize,
    /// JPEG quality for detail sheets / resized frames
    pub detail_jpeg_quality: u8,
    /// Max width for individual frames if send_mode == "individual"
    pub individual_max_width: u32,
}

impl Default for DetailExtractionConfig {
    fn default() -> Self {
        Self {
            padding_sec: 1.0,
            target_fps: 2.0,
            min_frames_per_segment: 4,
            max_frames_per_segment: 16,
            max_segments: 6,
            send_mode: "sheet".to_string(),
            detail_sheet_cell_width: 640,
            detail_sheet_cols: 4,
            detail_jpeg_quality: 92,
            individual_max_width: 1280,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpoint {
    pub provider_name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// "auto" | "low" | "high"
    pub image_detail: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout_sec: u64,
}

impl Default for ModelEndpoint {
    fn default() -> Self {
        Self {
            provider_name: "OpenAI 兼容".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            image_detail: "high".to_string(),
            temperature: 0.3,
            max_tokens: 4096,
            timeout_sec: 180,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptConfig {
    pub active_preset_id: String,
    pub overview_system_prompt: String,
    pub overview_user_prompt: String,
    pub detail_system_prompt: String,
    pub detail_user_prompt: String,
    pub merge_system_prompt: String,
    pub merge_user_prompt: String,
    /// Whether to run a final LLM pass to seamlessly weave detail findings into the overview description
    pub use_llm_merge: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub overview_system_prompt: String,
    pub overview_user_prompt: String,
    pub detail_system_prompt: String,
    pub detail_user_prompt: String,
    pub merge_system_prompt: String,
    pub merge_user_prompt: String,
}

impl Default for PromptConfig {
    fn default() -> Self {
        let p = default_prompt_presets().into_iter().next().unwrap();
        Self {
            active_preset_id: p.id,
            overview_system_prompt: p.overview_system_prompt,
            overview_user_prompt: p.overview_user_prompt,
            detail_system_prompt: p.detail_system_prompt,
            detail_user_prompt: p.detail_user_prompt,
            merge_system_prompt: p.merge_system_prompt,
            merge_user_prompt: p.merge_user_prompt,
            use_llm_merge: true,
        }
    }
}

pub fn default_prompt_presets() -> Vec<PromptPreset> {
    vec![
        PromptPreset {
            id: "general".into(),
            name: "通用视频整理（默认）".into(),
            description: "适合个人随手录制的长视频、日常记录与综合素材：总览全局、打标签、挑出细节丰富的片段再放大细看。".into(),
            overview_system_prompt: "你是一位极其细致的视频内容整理与视觉分析专家。你将看到一段视频按时间顺序抽取的关键帧合成大图（每格左上角标有「当前时间 / 总时长」，下方标有编号与时间码）。请准确、客观地总览视频内容，不要编造画面中没有出现的信息，并精准挑出那些信息密度高、动作复杂、包含小字/物品/人物互动或精彩高潮、值得进一步高清加密抽帧细看的片段。".into(),
            overview_user_prompt: r#"请结合下方视频信息与附带的 {{sheet_count}} 张总览大图，对整段视频进行总体分析：

- 文件名：{{filename}}
- 视频时长：{{duration_str}}（{{duration_sec}} 秒）
- 抽取帧数：{{frame_count}} 帧
- 关键帧索引表：
{{frame_index_table}}

请严格输出如下结构的 JSON（不要在 JSON 外添加多余解释，可用 ```json 包裹）：
```json
{
  "title": "为视频起一个简洁准确的中文标题（10~25字）",
  "overall_summary": "300~500字的视频总体描述：按时间顺序交代拍摄环境、主要人物/主体、核心事件脉络与画面风格",
  "tags": ["场景标签", "主题标签", "主体标签", "风格标签"],
  "timeline": [
    {
      "start_sec": 0,
      "end_sec": 30,
      "summary": "该时间段发生了什么"
    }
  ],
  "highlights": [
    {
      "start_sec": 12,
      "end_sec": 20,
      "title": "精彩点名称",
      "reason": "为什么精彩或值得标注"
    }
  ],
  "detail_segments": [
    {
      "start_sec": 10,
      "end_sec": 22,
      "label": "片段简短标题",
      "reason": "为什么这里细节较多/看不清，需要再抽帧放大细看（例如人物动作细节、物体/文字信息、精彩变化等）",
      "priority": "high"
    }
  ]
}
```
要求：
1. `detail_segments` 请挑选 2~5 个最值得二次加密抽帧细看的片段（`priority` 为 `high` 或 `medium`），`start_sec` 与 `end_sec` 必须是 0 到 {{duration_sec}} 之间的合理秒数，单段建议 3~20 秒。
2. 如果视频内容非常单一且无需细看，`detail_segments` 可以只挑 1~2 个最关键片段。
3. 所有描述使用简体中文。"#.into(),
            detail_system_prompt: "你正在进行视频分析的第二阶段（局部细节精看）。你已经看过视频总览，现在将看到某个重点片段经过高密度二次抽帧后的高清画面。请把注意力完全放在此前总览图中看不清的微细节上：具体动作过程、人物表情与衣着、物体纹理/型号、屏幕或标牌上的文字、光线与环境细节，避免重复泛泛的套话。".into(),
            detail_user_prompt: r#"【第一阶段视频总体描述】
{{overview_summary}}

【当前需要精看的片段】
- 片段名称：{{segment_label}}
- 时间区间：{{segment_start_str}} ~ {{segment_end_str}}（{{segment_start_sec}}s ~ {{segment_end_sec}}s）
- 挑出原因：{{segment_reason}}
- 二次抽帧清单：
{{detail_frame_table}}

请仔细观察附带的高清细节帧，严格输出如下 JSON：
```json
{
  "detailed_description": "200~400字的精细化画面描写，重点补充动作演进、主体特征、文字/物品细节与精彩瞬间",
  "key_details": [
    "具体观察到的细节要点 1",
    "具体观察到的细节要点 2"
  ],
  "visible_text": ["画面中辨认出的清晰文字、标牌、屏幕内容（没有则空数组）"],
  "objects_and_subjects": ["细分物体、人物特征、场景元素"],
  "extra_tags": ["基于细节补充的精准标签"]
}
```"#.into(),
            merge_system_prompt: "你是专业的视频档案撰写编辑。你的任务是在保留原有视频总体描述结构与准确时间线的基础上，把第二阶段高清细节精看得到的丰富细节自然、有条理地融合进去，形成一份信息完整、层次清晰、便于日后检索与回忆的终版视频描述。".into(),
            merge_user_prompt: r#"请将「初始总体描述」与「局部高清细节精看结果」融合成一份完整、丰富的最终视频描述：

【视频基本信息】
- 文件名：{{filename}}
- 时长：{{duration_str}}

【初始总体描述】
{{overview_summary}}

【已有标签】
{{tags}}

【第二阶段各片段高清细节发现】
{{detail_findings}}

请严格输出如下 JSON：
```json
{
  "enriched_summary": "融合后的完整视频描述（可分段，保留全局脉络，并在对应时间节点自然增补第二阶段发现的动作、物体、文字、情绪与精彩细节）",
  "merged_tags": ["去重并整合后的最终标签列表（6~15个）"],
  "key_takeaways": ["3~5条最值得记住的亮点或检索要点"]
}
```"#.into(),
        },
        PromptPreset {
            id: "travel_vlog".into(),
            name: "旅行 / 日常 Vlog 回忆录".into(),
            description: "偏重地点氛围、行程轨迹、美食风景、人物互动与精彩镜头筛选。".into(),
            overview_system_prompt: "你是一位擅长整理个人旅行和生活 Vlog 影像的档案助手。请根据视频关键帧总览大图，还原这段录像的行程氛围、地点特征、同行人物和最值得回味的精彩瞬间，并挑出风景最美、互动最丰富或出现地标/菜单/路牌的片段用于高清细看。".into(),
            overview_user_prompt: r#"请总览这段旅行/日常录像（{{filename}}，时长 {{duration_str}}，共 {{frame_count}} 帧，{{sheet_count}} 张总览大图）：

关键帧列表：
{{frame_index_table}}

请输出 JSON：
```json
{
  "title": "富有画面感的回忆录标题",
  "overall_summary": "按时间线描述行程变化、环境风景、光影天气、人物活动与整体氛围",
  "tags": ["地点/场景", "活动", "天气/时段", "氛围"],
  "timeline": [{"start_sec": 0, "end_sec": 30, "summary": "行程片段描述"}],
  "highlights": [{"start_sec": 10, "end_sec": 18, "title": "高光瞬间", "reason": "画面美感或情感亮点"}],
  "detail_segments": [
    {
      "start_sec": 10,
      "end_sec": 22,
      "label": "值得细看的片段",
      "reason": "如：出现地标路牌文字、美食特写、人物表情互动或绝美光影变化",
      "priority": "high"
    }
  ]
}
```"#.into(),
            detail_system_prompt: "你是旅行影像细节识别专家。请仔细查看该片段的高清加密抽帧，重点识别路牌/店名文字、菜品或纪念品细节、人物动作表情、建筑或自然景观特色。".into(),
            detail_user_prompt: r#"总览背景：{{overview_summary}}

当前精看片段：{{segment_label}}（{{segment_start_str}} ~ {{segment_end_str}}），原因：{{segment_reason}}
抽帧清单：
{{detail_frame_table}}

输出 JSON：
```json
{
  "detailed_description": "生动细致地还原该片段中的画面、人物神态、地标/食物与光影细节",
  "key_details": ["细节亮点1", "细节亮点2"],
  "visible_text": ["路牌/店招/菜单等文字"],
  "objects_and_subjects": ["关键元素"],
  "extra_tags": ["补充标签"]
}
```"#.into(),
            merge_system_prompt: "你是个人影像档案编辑，擅长把零散的细节发现优雅地写进原本的视频回忆录总述中，既具可读性又方便日后按关键词搜索。".into(),
            merge_user_prompt: r#"原总览描述：
{{overview_summary}}

已有标签：{{tags}}

各片段高清细节发现：
{{detail_findings}}

请融合输出 JSON：
```json
{
  "enriched_summary": "融合了地标文字、美食细节、人物互动与高光镜头的完整回忆录描述",
  "merged_tags": ["最终标签列表"],
  "key_takeaways": ["最值得珍藏的画面亮点"]
}
```"#.into(),
        },
        PromptPreset {
            id: "screen_tutorial".into(),
            name: "录屏 / 教程 / 会议演示精析".into(),
            description: "重点捕捉软件界面变化、代码/PPT文字、操作步骤与关键演示节点。".into(),
            overview_system_prompt: "你是一位技术文档与演示视频分析专家。你将看到一段录屏/教程/会议视频的关键帧总览大图。请理清演示主题与步骤脉络，并专门挑出包含密集文字、代码、图表、配置弹窗或核心操作步骤的片段进行高清二次抽帧读取。".into(),
            overview_user_prompt: r#"分析以下录屏/教程视频（{{filename}}，时长 {{duration_str}}，{{frame_count}} 帧）：
{{frame_index_table}}

输出 JSON：
```json
{
  "title": "教程/演示主题标题",
  "overall_summary": "概括演示目标、使用的软件/工具以及整体操作流程",
  "tags": ["工具名", "主题领域", "内容类型"],
  "timeline": [{"start_sec": 0, "end_sec": 60, "summary": "步骤概述"}],
  "highlights": [{"start_sec": 20, "end_sec": 40, "title": "关键步骤", "reason": "核心配置或结果展示"}],
  "detail_segments": [
    {
      "start_sec": 15,
      "end_sec": 35,
      "label": "高信息量界面/步骤",
      "reason": "界面文字/代码/参数设置较密，需要高清帧读取具体内容",
      "priority": "high"
    }
  ]
}
```"#.into(),
            detail_system_prompt: "你是技术录屏 OCR 与步骤解析专家。请从高清细节帧中准确读出界面名称、菜单路径、关键参数、代码/命令、PPT 要点及操作先后顺序。".into(),
            detail_user_prompt: r#"视频总览：{{overview_summary}}
当前片段：{{segment_label}}（{{segment_start_str}} ~ {{segment_end_str}}），原因：{{segment_reason}}
抽帧清单：
{{detail_frame_table}}

输出 JSON：
```json
{
  "detailed_description": "逐步还原该片段的具体操作、界面状态与关键信息",
  "key_details": ["操作步骤或参数要点"],
  "visible_text": ["屏幕上清晰可见的标题、命令、参数或代码片段"],
  "objects_and_subjects": ["涉及的界面/面板/工具"],
  "extra_tags": ["技术关键词标签"]
}
```"#.into(),
            merge_system_prompt: "请把原本的视频大纲与各关键界面的高清操作细节合并为一份清晰、可直接复查的步骤化总结。".into(),
            merge_user_prompt: r#"初始总览：
{{overview_summary}}

标签：{{tags}}

各片段高清细节：
{{detail_findings}}

输出 JSON：
```json
{
  "enriched_summary": "融合了具体参数、界面文字与操作步骤的完整技术总结",
  "merged_tags": ["技术标签"],
  "key_takeaways": ["核心知识点/操作要点"]
}
```"#.into(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub workspace_dir: String,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub overview_model: ModelEndpoint,
    /// If true, Pass 2 detail analysis uses `detail_model`; otherwise shares `overview_model`
    pub use_separate_detail_model: bool,
    pub detail_model: ModelEndpoint,
    pub picker: PickerConfig,
    pub detail_extraction: DetailExtractionConfig,
    pub prompts: PromptConfig,
    /// Auto-continue from Pass 1 overview into Pass 2 detail extraction & enrichment
    pub auto_run_detail_pass: bool,
    /// Max overview contact sheets sent per VLM request (0 = send all at once)
    pub max_overview_sheets_per_call: usize,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            workspace_dir: String::new(),
            ffmpeg_path: String::new(),
            ffprobe_path: String::new(),
            overview_model: ModelEndpoint::default(),
            use_separate_detail_model: false,
            detail_model: ModelEndpoint {
                model: "gpt-4o".to_string(),
                ..ModelEndpoint::default()
            },
            picker: PickerConfig::default(),
            detail_extraction: DetailExtractionConfig::default(),
            prompts: PromptConfig::default(),
            auto_run_detail_pass: true,
            max_overview_sheets_per_call: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameQuality {
    pub sharpness: f64,
    pub luma: f64,
    pub contrast: f64,
    pub entropy: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinInfo {
    pub idx: usize,
    pub t0: f64,
    pub t1: f64,
    pub kind: String,
    pub score: f64,
    pub quota: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameItem {
    pub index: usize,
    pub timestamp: f64,
    pub timecode: String,
    pub path: String,
    pub filename: String,
    pub score: f64,
    pub bin_score: f64,
    pub kind: String,
    pub quality: FrameQuality,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionResult {
    pub output_dir: String,
    pub budget: usize,
    pub mode: String,
    pub sample_fps: f64,
    pub bin_sec: f64,
    pub bins: Vec<BinInfo>,
    pub frames: Vec<FrameItem>,
    pub contact_sheets: Vec<String>,
    pub sheet_quality: u8,
    pub hot_bins: usize,
    pub cold_bins: usize,
    pub candidates: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEvent {
    pub start_sec: f64,
    pub end_sec: f64,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighlightItem {
    pub start_sec: f64,
    pub end_sec: f64,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailSegment {
    pub id: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub label: String,
    pub reason: String,
    pub priority: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewResult {
    pub title: String,
    pub overall_summary: String,
    pub tags: Vec<String>,
    pub timeline: Vec<TimelineEvent>,
    pub highlights: Vec<HighlightItem>,
    pub detail_segments: Vec<DetailSegment>,
    pub raw_response: String,
    pub model_used: String,
    pub usage: TokenUsage,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentDetailResult {
    pub segment_id: String,
    pub label: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub padded_start_sec: f64,
    pub padded_end_sec: f64,
    pub reason: String,
    pub frames: Vec<FrameItem>,
    pub contact_sheets: Vec<String>,
    pub detailed_description: String,
    pub key_details: Vec<String>,
    pub visible_text: Vec<String>,
    pub objects_and_subjects: Vec<String>,
    pub extra_tags: Vec<String>,
    pub raw_response: String,
    pub model_used: String,
    pub usage: TokenUsage,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrichedResult {
    pub enriched_summary: String,
    pub merged_tags: Vec<String>,
    pub key_takeaways: Vec<String>,
    pub raw_response: String,
    pub model_used: String,
    pub usage: TokenUsage,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoRecord {
    pub id: String,
    pub file_path: String,
    pub filename: String,
    pub output_dir: String,
    /// "idle" | "extracting" | "extracted" | "overviewing" | "overview_done" | "detailing" | "enriching" | "completed" | "error"
    pub status: String,
    pub error_message: Option<String>,
    pub meta: Option<VideoMeta>,
    pub extraction: Option<ExtractionResult>,
    pub overview: Option<OverviewResult>,
    pub detail_results: Vec<SegmentDetailResult>,
    pub enriched: Option<EnrichedResult>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineProgressEvent {
    pub video_id: String,
    pub stage: String,
    pub progress: f32,
    pub message: String,
    pub level: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub ffmpeg_found: bool,
    pub ffmpeg_path: String,
    pub ffprobe_found: bool,
    pub ffprobe_path: String,
    pub workspace_dir: String,
}

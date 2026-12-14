# ClipSieve 代码设计文档（Agent 施工用）

> 版本：v1.0 · 状态：可开工
> 上游调研：[重复视频查找调研报告.md](./重复视频查找调研报告.md)
> 本文件是**施工说明书**：Agent 照此写代码；与本文冲突的直觉以本文为准，本文没写的按第 14 章自行决策并在 PR 说明里记录。

---

## 0. 阅读顺序

| 章节 | 谁必须读 | 作用 |
|---|---|---|
| 1 目标与验收 | 全部 | 判断「做完了没有」的唯一标准 |
| 2 技术选型 | 全部 | 锁定依赖版本，禁止擅自升级/替换 |
| 3 工作区结构 | 全部 | 文件放哪、crate 边界 |
| 4 领域模型 | 全部 | 全项目共享类型，先写它 |
| 5 模块设计 | 按任务分配读 | 每个模块的 API 契约与算法 |
| 6 存储 | 后端任务 | SQLite schema、缓存版本化 |
| 7 并发 | 后端任务 | 线程模型、取消、进度 |
| 8 GUI | 前端任务 | egui 0.38 的 App 结构、页面、时间轴控件 |
| 9 参数表 | 全部 | 所有可调参数的默认值与范围 |
| 10 测试 | 全部 | 每阶段必须交付的测试 |
| 11 里程碑 | 全部 | P0→P4 的任务拆分与完成定义 |
| 12 规范 | 全部 | 代码风格、日志、错误处理、unsafe |
| 13 风险 | 全部 | 已知坑，别重蹈 |
| 14 决策约定 | 全部 | 本文没写时怎么办 |

---

## 1. 目标与验收

### 1.1 一句话目标

> 给定一个（或一批）视频，找出**重复副本**与**包含关系**：哪段画面出现在哪个视频的第几秒。

### 1.2 核心场景（最高优先级）

```
文件夹/
├── long.mp4      T ≈ 3600 s
└── clip.mp4      t = 任意（15 s / 90 s / 5 min / 40 min 都可能）
                  内容 = long.mp4 的 [O, O+t)
```

**必须输出**：clip ⊂ long，起点 O，长度 t，以及「片段第 X 秒 ↔ 长视频第 Y 秒」的对应点。

### 1.3 必须支持的副本类型

| # | 类型 | 定义 | 判定依据 |
|---|---|---|---|
| R1 | 整段重复 | 同内容，可能重编码/改分辨率/改码率 | 帧哈希逐位置相似 |
| R2 | 画面裁剪 | 黑边裁掉，或取景裁掉一部分 | 黑边假设 + 感知哈希/嵌入 |
| R3 | 镜像翻转 | 水平翻转 | 镜像帧再比一遍 |
| R4 | 重新剪辑 | 重编码、轻微时间位移、拼接 | 相关系数 + burst 对齐 |
| R5 | **片段包含** | 短的是长的一部分，位置任意、长度任意 | 稠密嵌入 + 偏移投票 |

### 1.4 验收标准（Definition of Done）

| 指标 | 门槛 | 测法 |
|---|---|---|
| R5 召回 | 合成语料 6 类 × 20 样本，召回 ≥ 0.90 | 见 10.3 |
| R5 偏移误差 | abs(O_pred − O_true) ≤ 5 s（默认采样间隔），理想 ≤ 2 s | 同上 |
| R5 段长误差 | abs(t_pred − t_true) ≤ max(5 %, 2 s) | 同上 |
| R1–R4 召回 | 每类 ≥ 0.90 | 同上 |
| 总体误报 | 无关视频对 FPR ≤ 0.01 | 100 个负样本 |
| 方向 | 必须标出「谁是源、谁是片段」 | UI 断言 |
| 性能 | 1 h 视频首扫 ≤ 5 min（4 核），缓存命中重扫 ≤ 5 s | 基准测试 |
| 内存 | 10 000 文件库峰值 ≤ 2 GB | 基准测试 |
| 可解释 | 结果能给出对应时间点，供人工复核 | UI 断言 |

**明确不做**：视频剪辑、自动删除（只给建议）、在线视频下载、人脸/物体识别。

---

## 2. 技术选型（锁定）

### 2.1 依赖清单

| 用途 | crate | 版本 | 许可 | 备注 |
|---|---|---|---|---|
| GUI | `eframe` | 0.38 | MIT/Apache-2.0 | **App trait 是 `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame)`，不是 `update`** |
| GUI | `egui` | 0.38 | MIT/Apache-2.0 | 与 eframe 同版本 |
| GUI | `egui_extras` | 0.38 | MIT/Apache-2.0 | 保留给表格与图像加载器；当前列表未使用 TableBuilder |
| GUI | `rfd` | 0.18 | MIT | 原生文件/目录选择对话框 |
| GUI | `trash` | 5.4 | MIT | 删除走回收站，不直接 unlink |
| 推理 | `ort` | 2.0.0-rc.15 | MIT/Apache-2.0 | features: `load-dynamic` + `ndarray` |
| 数组 | `ndarray` | 0.17 | MIT/Apache-2.0 | ort 输入张量 |
| 图像 | `image` | 0.25 | MIT/Apache-2.0 | 仅缩略图 |
| 并行 | `rayon` | 1.12 | MIT/Apache-2.0 | 帧哈希、配对比较 |
| 通道 | `crossbeam-channel` | 0.5 | MIT/Apache-2.0 | 进度/事件 |
| 存储 | `rusqlite` | 0.44 | MIT | features: `bundled` |
| 错误 | `thiserror` | 2.0 | MIT/Apache-2.0 | 库层 |
| 错误 | `anyhow` | 1 | MIT/Apache-2.0 | 仅 bin 层 |
| CLI | `clap` | 4.6 | MIT/Apache-2.0 | derive |
| 序列化 | `serde` | 1 | MIT/Apache-2.0 | 配置 + 结果 |
| 配置 | `toml` | 0.9 | MIT/Apache-2.0 | |
| 日志 | `tracing` + `tracing-subscriber` | 0.1 | MIT | |
| 哈希 | `blake3` | 1.8 | CC0/Apache-2.0 | 文件级去重 |
| 位运算 | `bitvec` | 1 | MIT | 1000-bit 窗口哈希（可选） |
| DCT | `rustdct` | 0.7 | MIT/Apache-2.0 | 3D-DCT（可选） |
| FFT | `rustfft` | 6 | MIT/Apache-2.0 | chroma 词 |
| 音频 | `rusty-chromaprint` | 0.3 | MIT | 可选后端 |

**禁止**：`opencv`、`ffmpeg-next`、`ac-ffmpeg`（许可传染 + 分发困难）。视频解码一律走**外部 ffmpeg 进程**。

### 2.2 外部依赖

| 组件 | 要求 | 检测方式 |
|---|---|---|
| `ffmpeg` | ≥ 6.0，支持 `-skip_frame nokey`、`rawvideo` | 启动时 `ffmpeg -version` 解析 |
| `ffprobe` | 同版本 | 同上 |
| ONNX Runtime | 1.23.x 动态库 | 首次用 AI 时定位/下载，见 5.3.1 |

版本探测失败必须给出可操作信息，不能只说 "ffmpeg not found"。

---

## 3. 工作区结构

```
RUST VDF/
├── Cargo.toml                  # [workspace]
├── rust-toolchain.toml
├── docs/
│   ├── 重复视频查找调研报告.md
│   └── ClipSieve-代码设计.md
├── crates/
│   ├── cs-core/                # 类型、配置、错误、进度、取消
│   ├── cs-media/               # ffmpeg/ffprobe 封装、看门狗、进程池
│   ├── cs-fingerprint/         # chroma 词、PDQ、pHash、黑边、帧对齐
│   ├── cs-ai/                  # ONNX 接入、DINOv2、量化嵌入、偏移投票
│   ├── cs-index/               # 时长分桶、音频倒排索引、汉明
│   ├── cs-match/               # 音频段、视觉确认、聚类、拆链
│   ├── cs-store/               # SQLite schema 与读写
│   ├── cs-pipeline/            # 编排：scan → fingerprint → match → store
│   ├── cs-cli/                 # clap 命令
│   └── cs-gui/                 # eframe 0.38 应用
└── testdata/                   # 合成语料生成脚本 + 小型固定样本
```

### 3.1 依赖方向（严格单向）

```
cs-core  ← 所有人
cs-media ← cs-fingerprint, cs-ai
cs-fingerprint ← cs-index, cs-match
cs-ai ← cs-match
cs-index ← cs-match
cs-match ← cs-pipeline
cs-store ← cs-pipeline
cs-pipeline ← cs-cli, cs-gui
```

**cs-gui 不得直接依赖 cs-media / cs-ai**，只能通过 cs-pipeline 的公开 API + 事件通道。

---

## 4. 领域模型（cs-core）

### 4.1 基础类型

```rust
// crates/cs-core/src/types.rs
use std::{path::PathBuf, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct FileId(pub u64);

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub duration: Duration,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    pub codec: String,
    pub bitrate: Option<u64>,
}

/// 32×32 灰度帧，1024 字节
#[derive(Clone)]
pub struct Gray32(pub Box<[u8; 1024]>);

/// 224×224 RGB24，150 528 字节（勿放栈上）
#[derive(Clone)]
pub struct Rgb224(pub Box<[u8; 150_528]>);

/// PDQ 256 bit
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PdqHash(pub [u64; 4]);

/// DINOv2-small 嵌入，int8 量化，384 字节
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct QuantEmbedding(pub Box<[i8; 384]>);

/// 32-bit 音频 chroma 词
pub type AudioWord = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeRange { pub start_ms: u64, pub end_ms: u64 }

impl TimeRange {
    pub fn len_ms(&self) -> u64 { self.end_ms.saturating_sub(self.start_ms) }
    pub fn overlaps(&self, o: &TimeRange) -> bool { self.start_ms < o.end_ms && o.start_ms < self.end_ms }
}
```

### 4.2 指纹

```rust
// crates/cs-core/src/fingerprint.rs
#[derive(Clone, Debug)]
pub struct AudioFingerprint {
    pub words: Vec<AudioWord>,
    pub words_per_sec: f32,          // ≈ 8.077
    pub state: AudioState,           // Ok | Silent | Repetitive | NoAudio | Failed
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioState { Ok, Silent, Repetitive, NoAudio, Failed }

#[derive(Clone, Debug)]
pub struct VisualSample {
    pub ts_ms: u64,
    pub phash: PdqHash,              // 主哈希
    pub phash_flipped: PdqHash,      // 镜像（R3）
    pub phash_cropped: Option<PdqHash>, // 去黑边（R2）
    pub border: Option<Border>,
    pub quality: u8,                 // 0–100
}

#[derive(Clone, Copy, Debug)]
pub struct Border { pub left: u16, pub right: u16, pub top: u16, pub bottom: u16 }

/// 稠密嵌入时间线（R5 用）
#[derive(Clone, Debug)]
pub struct DenseTimeline {
    pub interval_ms: u32,
    pub frames: Vec<Option<QuantEmbedding>>,   // None = 空槽，位置保留
}

impl DenseTimeline {
    pub fn len(&self) -> usize { self.frames.len() }
    pub fn ts_ms(&self, i: usize) -> u64 { i as u64 * self.interval_ms as u64 }
}
```

### 4.3 结果

```rust
// crates/cs-core/src/result.rs
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RelationKind {
    Identical, SameContent, Flipped, Cropped, SubClip, Similar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side { A, B }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AlgorithmFlags(pub u8);
impl AlgorithmFlags {
    pub const PDQ: Self   = Self(1 << 0);
    pub const GRAY: Self  = Self(1 << 1);
    pub const AUDIO: Self = Self(1 << 2);
    pub const AI: Self    = Self(1 << 3);
}

#[derive(Clone, Debug)]
pub struct MatchEvidence {
    pub visual_score: f32,            // 0..1
    pub audio_score: Option<f32>,
    pub ai_score: Option<f32>,
    pub algorithms: AlgorithmFlags,
}

#[derive(Clone, Debug)]
pub struct PairMatch {
    pub a: FileId,
    pub b: FileId,
    pub kind: RelationKind,
    pub clip_is: Side,                // 短的一方
    pub offset_ms: u64,               // 片段在源中的起点 = 源起点 − 片段起点
    pub segments: Vec<TimeRange>,
    pub evidence: MatchEvidence,
}

#[derive(Clone, Debug)]
pub struct Group { pub id: u32, pub kind: RelationKind, pub source: FileId, pub members: Vec<GroupMember> }

#[derive(Clone, Debug)]
pub struct GroupMember { pub file: FileId, pub role: MemberRole, pub offset_ms: Option<u64>, pub shared: Vec<TimeRange> }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemberRole { Source, Copy, Clip }
```

> **offset_ms 的定义（易错，必须记住）**
>
> `PairMatch.offset_ms = 源时间轴上的共享段起点 − 片段时间轴上的共享段起点`。
> 两条时间轴的原点不同，**源位置本身不是偏移**。直接把源位置当偏移上报，
> 会让「在第 90 秒切出来的片段」报成「第 94 秒」——因为那段音频在源里确实
> 位于 94 秒处，但片段是从它自己的 4 秒处开始的。
> 实测改正后偏移误差从 4.1 s 降到 0.009 s。
>
> 取值时用**最长共享段**，不要用第一段：位置更靠前的短误命中会左右整个配对的偏移。

### 4.4 取消与进度

```rust
// crates/cs-core/src/progress.rs
#[derive(Clone, Default)]
pub struct CancelToken(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelToken {
    pub fn new() -> Self { Self::default() }
    pub fn cancel(&self) { self.0.store(true, std::sync::atomic::Ordering::Relaxed) }
    pub fn is_cancelled(&self) -> bool { self.0.load(std::sync::atomic::Ordering::Relaxed) }
    pub fn check(&self) -> Result<(), Cancelled> { /* ... */ }
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
    pub current: Option<PathBuf>,
    pub eta: Option<Duration>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Probing, Hashing, AudioFp, Embedding, DenseSampling,
    AudioMatch, AiMatch, VisualVerify, Grouping, Saving,
}
```

### 4.5 配置

```rust
// crates/cs-core/src/config.rs
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub media: MediaConfig,
    pub visual: VisualConfig,
    pub audio: AudioConfig,
    pub ai: AiConfig,
    pub match_cfg: MatchConfig,
    pub store: StoreConfig,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AiConfig {
    pub enabled: bool,                 // 默认 false
    pub model_path: Option<PathBuf>,   // None = 自动下载到 cache/ai
    pub runtime_path: Option<PathBuf>, // None = 系统库或自动下载
    pub intra_threads: usize,          // 默认 min(核心数/2, 8)
    pub max_batch: usize,              // 默认 16
    pub hit_percent: f32,              // 默认 0.89
    pub min_consistent_hits: u32,      // 默认 4（自适应见 5.3.6）
    pub offset_tolerance_secs: f32,    // 默认 30.0
    pub max_frames_per_file: usize,    // 默认 400
    pub base_interval_secs: f32,       // 默认 5.0
}
```

> 完整参数表见第 9 章；`Default` 实现必须与表一致，且**有单元测试断言默认值**。

---

## 5. 模块设计

### 5.1 cs-media：ffmpeg 封装

**职责**：一切与外部进程打交道的事。上层绝不直接 `Command::new("ffmpeg")`。

```rust
// crates/cs-media/src/lib.rs
pub struct MediaTools { ffmpeg: PathBuf, ffprobe: PathBuf, version: FfmpegVersion }

impl MediaTools {
    /// 启动时探测；失败返回带修复建议的错误
    pub fn discover() -> Result<Self, MediaError>;
    pub fn probe(&self, path: &Path) -> Result<MediaInfo, MediaError>;

    /// 抽 N 个采样点的帧
    pub fn extract_samples(
        &self, path: &Path, times: &[Duration],
        want: SampleKind, cancel: &CancelToken,
    ) -> Result<Vec<Option<Frame>>, MediaError>;

    /// 稠密关键帧扫描（AI 用）：流式回调
    pub fn stream_dense_frames(
        &self, path: &Path, interval: Duration, max_frames: usize,
        on_frame: &mut dyn FnMut(Rgb224), cancel: &CancelToken,
    ) -> Result<usize, MediaError>;

    /// 音频 → 单声道 s16le PCM 流
    pub fn stream_audio_pcm(
        &self, path: &Path, sample_rate: u32,
        on_chunk: &mut dyn FnMut(&[u8]), cancel: &CancelToken,
    ) -> Result<(), MediaError>;
}
```

#### 5.1.1 采样抽帧（R1–R4）

```
ffmpeg -hide_banner -loglevel error -nostdin -threads 1
       -ss <t> -i <file> -vf "scale=32:32:flags=area,format=gray"
       -frames:v 1 -f rawvideo -pix_fmt gray pipe:1
```

- `-ss` 必须在 `-i` **之前**（关键帧快进）。需要精确帧时用双段式 `-ss X -i F -ss 0`。
- 返回字节数必须 == 1024，否则该样本记 `None`。
- **P1 先做「每采样点一个进程」的简单版**；P3 再优化成单进程多输出。

#### 5.1.2 稠密扫描（R5，照抄 VDF）

```
ffmpeg -hide_banner -loglevel error -nostdin
       -skip_frame nokey -an -sn -dn
       -i <file>
       -vf "fps=1/<interval>:round=up,scale=224:224:flags=bicubic,format=rgb24"
       -frames:v <max_frames>
       -f rawvideo -pix_fmt rgb24 pipe:1
```

**三个必须保留的细节**：
1. `-skip_frame nokey`：只解码关键帧，这是能扫 1 h 视频的前提。
2. `fps=...:round=up`：默认 nearest 舍入会让「只有 t=0 一个关键帧」的短视频输出 0 帧。
3. `-an -sn -dn`：禁掉音频/字幕/数据流。

#### 5.1.3 音频

```
ffmpeg -hide_banner -loglevel error -nostdin -threads 1
       -i <file> -map 0:a:0 -vn -ac 1 -ar 11025 -f s16le pipe:1
```

无音轨时 ffmpeg 报 `matches no streams` / `does not contain any stream` → 必须识别为 `AudioState::NoAudio`，不是错误。

#### 5.1.4 看门狗（必须实现）

```rust
// timeout = clamp(window_secs * 5.0 + 10.0, 60s, 360s)
// 触发时 kill 子进程并返回 MediaError::Timeout { secs }
```

- **必须有读超时**：同步 `read()` 在 ffmpeg 卡死时永不返回（VDF #865）。
- 读循环用独立线程 + `recv_timeout`，或看门狗线程 kill。
- 子进程退出后**必须** `wait()` 回收，否则僵尸进程累积。

#### 5.1.5 进程池

```rust
pub struct DriveGroup {
    pub root: PathBuf,
    pub concurrency: usize,   // SSD: 4–8；HDD: 1–2；网络盘: 1
}
```

- 按挂载点分组（Windows 盘符，Unix `/proc/mounts`）。
- HDD 必须限并发，否则寻道抖动让扫描慢 5–10 倍（VDF `DriveScanPlanner` 的核心动机）。

---

### 5.2 cs-fingerprint：视觉与音频指纹

#### 5.2.1 PDQ（主哈希）

```rust
pub fn pdq_from_gray32(frame: &Gray32) -> (PdqHash, u8);
```

1. 32×32 灰度 → 二维 DCT，取 **16×16 低频**（跳过 DC）；
2. 中位数（不含 DC）；
3. `bit_i = coef_i > median`，共 256 bit；
4. quality = 帧**标准差**归一化 0–100（std/32 饱和）；**quality < 50 的帧不参与匹配**。

> **修正（v1.1，实测）**：原设计写的是「梯度能量归一化」。实现后语料全部样本被判
> quality=0，视觉通道静默停摆。原因：32×32 是面积加权降采样，邻域差极小，梯度均值
> 远低于阈值。改用标准差后，平坦帧仍为 0，正常内容稳定在 50 以上。
> 相关单元测试：`pdq::tests::textured_frames_score_higher_than_blank`。

> 备选：`threatengine`（MIT）的 pdq 模块；但需确认其输入尺寸约定。P1 先自写并用合成语料验证（见 13.2）。

#### 5.2.2 镜像哈希（R3）

```rust
pub fn flip_gray32(f: &Gray32) -> Gray32;   // 行内倒序
```

一次性算好存两份（`phash` + `phash_flipped`），**不要**在比较时现场翻转重算。

#### 5.2.3 黑边检测（R2）

```rust
pub struct BorderDetector;
impl BorderDetector {
    /// 输入同一视频的若干 64×64 分析帧
    pub fn detect(&self, frames: &[Gray64]) -> Option<Border>;
}
```

规则（照抄 VideoCull `duplicate-frames.js`）：
- 从四边向内数暗行/暗列：行最大值 ≤ 24 记暗行；
- **只接受成对对称**：`abs(top−bottom) ≤ 1` 且都 ≥ 3 行，左右同理；
- 单侧暗区视为画面，不裁；
- 裁完剩余画面 ≥ 64×0.3，否则放弃。

裁剪后面积加权重采样成 32×32 → 算 PDQ → 存 `phash_cropped`。

#### 5.2.4 音频 chroma 词（R5 召回）

```rust
pub const SAMPLE_RATE: u32 = 11_025;
pub const FRAME_SIZE: usize = 4096;
pub const HOP_SIZE: usize = 1365;
pub const WORDS_PER_SEC: f32 = 11_025.0 / 1365.0;  // ≈ 8.077

pub struct ChromaWordStream;
impl ChromaWordStream {
    pub fn push(&mut self, pcm_s16le: &[u8]);   // 任意分块
    pub fn finish(self) -> Vec<AudioWord>;
}
pub fn classify(words: &[AudioWord]) -> AudioState;
```

1. Hann 窗 → `rustfft` 4096 点 FFT；
2. 12 维 chroma：27.5 Hz–3520 Hz → `floor(12*log2(f/27.5)) % 12`；
3. **逐带白化**：每个频带除以自己的局部均值，窗口取**居中**的 ±16 帧；
4. 时间平滑 `[0.25, 0.5, 1, 0.5, 0.25]`（居中，边缘夹取）；
5. 32 组音级对（12 相邻 + 12 小三度 + 8 三全音）谁更响 → 1 bit；
6. 能量 < 1e-10 → 词 = 0；
7. 零词占比 ≥ 50 % → `Silent`；不同词占比 < 0.2 → `Repetitive`；否则 `Ok`。

白化必须是**除法 + 居中窗口**，两条都是硬要求：

* **除法而非减法**。有损重编码对每个频带施加近似恒定的增益，比值能精确抵消，
  差值会留下残差；残差大到一定程度，一帧里的 32 个比较全部读成同一方向，词塌缩
  成常量。
* **居中窗口而非滑动平均**。因果滑动平均带着此前全部帧的状态，于是「从源中间切出的
  片段」看到的均值与源在同一时刻看到的均值不同。实测噪声底源的 30 s 片段，前 4 s
  与源的块一致率只有 0.64，要 8 s 后才到 0.92——整段开头不可用，所有片段都丢掉真实
  起点。改成居中窗口后，同一段音频在不同前置上下文下的词一致率为 1.000。

代价：词不能在流式处理中即时产出。实现保留每帧的 12 个频带能量（48 B/帧，1 h 音频
约 1.4 MB），在 `finish()` 里一次性算词。`push()` 仍是任意分块、仍不占 PCM 常驻内存。

#### 5.2.5 帧对齐（别漏）

```rust
pub fn snap_to_frame(ts: f64, fps: Option<f64>) -> f64;
// fps 为 23.98/29.97/59.94 时先换成 N*1000/1001
// snapped = (round(ts*rate) - 0.25) / rate
```

原因：seek 落在两帧之间时，容器 time base 决定取前一帧还是后一帧，同一文件与其 remux 会差一帧。

---

### 5.3 cs-ai：稠密嵌入与偏移投票（R5 核心）

#### 5.3.1 模型与运行时

```rust
pub struct Embedder {
    session: ort::session::Session,
    input_name: String,
    output_name: String,
    cls_from_hidden: bool,
}
impl Embedder {
    pub fn load(model: &Path, threads: usize) -> Result<Self, AiError>;
    pub fn embed_batch(&mut self, frames: &[&Rgb224]) -> Result<Vec<QuantEmbedding>, AiError>;
}
```

- 模型：`dinov2-small-int8.onnx`（384 维，Apache-2.0），SHA256 校验后落盘到 `cache/ai/`。
- 预处理：`(px − mean*255) / (std*255)`，`mean=[0.485,0.456,0.406]`，`std=[0.229,0.224,0.225]`。
- 输入 `[batch, 3, 224, 224]` f32（NCHW）。
- 输出优先 `image_embeds` → `pooler_output` → 第一个；若 `[b, tokens, dim]` 取 token 0（CLS）。
- **先 L2 归一化再量化**：`q = clamp(round(x*127), -127, 127) as i8`。
- `SessionOptions.intra_threads = min(cores/2, 8)`（推理与解码抢核）。

#### 5.3.2 量化相似度

```rust
pub fn cosine(a: &QuantEmbedding, b: &QuantEmbedding) -> f32 {
    let dot: i32 = a.0.iter().zip(b.0.iter()).map(|(x, y)| *x as i32 * *y as i32).sum();
    (dot as f32 / (127.0 * 127.0)).clamp(-1.0, 1.0)
}
```

**必须 clamp**：量化后自身点积可能 > 127²，不 clamp 会让 `1 − sim` 变负数。

#### 5.3.3 Sign-LSH 预筛

```rust
pub fn sign_signature(e: &QuantEmbedding) -> [u64; 6];   // 384/64
pub fn hamming(a: &[u64; 6], b: &[u64; 6]) -> u32;
/// E = D*acos(t)/π, σ² = D*p*(1−p), bound = ceil(E + 4.6σ)
pub fn signature_bound(cos_threshold: f32) -> u32;
```

D=384、t=0.89 → p≈0.1557、E≈59.8、σ≈7.1、**bound ≈ 93**。单元测试断言这个数值。

#### 5.3.4 偏移投票（核心算法）

```rust
pub struct VoteConfig { pub hit_threshold: f32, pub min_hits: u32, pub offset_tolerance_ms: u64 }
pub struct PartialMatch { pub offset_ms: u64, pub similarity: f32, pub hit_count: u32, pub segments: Vec<TimeRange> }

pub fn match_timelines(source: &DenseTimeline, clip: &DenseTimeline, cfg: &VoteConfig) -> Option<PartialMatch>;
```

```
for c in 0..clip.len():
    if clip[c].is_none(): continue
    for s in 0..source.len():
        if source[s].is_none(): continue
        if hamming(sign(clip[c]), sign(source[s])) > bound: continue
        if cosine(clip[c], source[s]) < hit_threshold: continue
        hits.push((offset = source.ts(s) - clip.ts(c), score = cosine))

if hits.len() < min_hits: return None
median = median(hits.offsets)
consistent = hits where abs(o - median) <= offset_tolerance
if consistent.len() < min_hits: return None
return PartialMatch { offset: median, sim: mean(consistent.scores), ... }
```

复杂度 `O(len_clip × len_source)`。1 h 源（360 帧）× 5 min 片段（60 帧）= 21 600 次，可接受。**但必须先用候选筛选**（5.5.4）。

> **修正（v1.2，接入 ONNX 后实测）**：偏移投票原设计只有「一致性命中数 ≥ 法定人数」，
> 实测在真实语料上大量误报，必须再补四道约束：
>
> 1. **覆盖率**：命中要连续覆盖片段一定比例（`min_covered_share`，默认 0.5）。
>    散落各处的偶然命中会拼出比片段还长的共享段（25 s 片段报成 85 s）。
> 2. **每片段帧只留一个命中**：`-skip_frame nokey` 让相邻槽位落到同一源帧，一帧多投
>    会抬高某个簇、挤掉正确偏移（140 s 的片段报成 105 s，甚至 30 s）。
> 3. **容差按网格收紧**：固定 30 s 容差横跨 6 个 5 s 槽，会把两个真实对齐点粘成一簇。
>    取 `min(配置值, 2 × 帧间隔)`。
> 4. **偏移取中位数，不取众数**：众数在大容差下落在簇交界，实测差 75 s。
>
> 另外两条结构性约束：**采样间隔必须落库**（schema v4 `dense_grids`），读时重推会把
> 两个文件放到不同网格；**ONNX 会话必须进程级共享**，一进程只允许一个 Environment。

#### 5.3.5 采样间隔策略（与 VDF 的关键差异）

```rust
pub fn intervals(src_dur: Duration, cfg: &AiConfig) -> (Duration, Duration) {
    let base = cfg.base_interval_secs;                       // 5.0
    let src = (src_dur.as_secs_f32() / cfg.max_frames_per_file as f32)
        .max(base).div_ceil(base) * base;                    // 5 的整数倍
    (Duration::from_secs_f32(src), Duration::from_secs_f32(base))
}
```

- **源用 base 的整数倍，片段固定 base**，保证网格对齐（VDF 两边各自 clamp 会错位，见调研报告 9.2 第 4 步）。
- 1 h 源：`3600/400 = 9 → ceil(9/5)*5 = 10 s → 360 帧`。
- 5 min 片段：5 s → 60 帧。

#### 5.3.6 自适应法定人数（第二个差异）

```rust
pub fn min_hits(clip_frames: usize, overlap_ratio: f32) -> u32 {
    let expected = (clip_frames as f32 * overlap_ratio) as u32;   // ≈ 0.33
    (expected / 4).max(3).min(8)
}
```

| 片段 | 帧数 | 期望命中 | min_hits |
|---|---|---|---|
| 15 s | 3 | 1 | 3（下限） |
| 90 s | 18 | 6 | 3 |
| 5 min | 60 | 20 | 5 |
| 40 min | 480 | 158 | 8（上限） |

短片段靠「更严的 cosine 阈值 + 更小的 min_hits」，而不是被比例门直接丢弃。

---

### 5.4 cs-index：索引

```rust
pub struct DurationBuckets;   // 1 s 桶，±tolerance 展开
pub struct AudioIndex {       // 倒排索引
    bits: u8, starts: Vec<u32>, entry_track: Vec<u32>, entry_pos: Vec<u32>,
    common: HashSet<AudioWord>,
}
impl AudioIndex {
    pub fn build(tracks: &[(FileId, &[AudioWord])]) -> Self;
    pub fn lookup(&self, w: AudioWord, f: impl FnMut(FileId, u32));
}
```

- `INDEX_STEP = 4`，`COMMON_WORD_SHARE = 0.01`，`COMMON_LIMIT = 25`。
- **两个闸门同时生效**：`effective = max(ceil(track_count × share), common_limit, 3)`，
  出现于超过 `effective` 个文件的词才丢弃。

> **修正（v1.1，实测）**：原设计只有比例闸门。一个满是副本的目录里，被证明重复的
> 那段音频本来就出现在多数文件中，比例闸门会把它当「常见词」整段丢掉——恰好在最需要
> 召回的场合失明。绝对下限 `common_limit` 是必需的第二个闸门。
- `bits = clamp(ceil(log2(total/4)), 10, 24)`，哈希 `(w.wrapping_mul(0x9e3779b1)) >> (32 − bits)`。
- 规模：10 000 h ≈ 7.3×10⁷ 项 ≈ 580 MB → **超过 2 000 h 必须分片**（见 13.5）。

---

### 5.5 cs-match：匹配与分组

#### 5.5.1 音频段（R5 召回层）

```rust
/// 词索引，不是毫秒；两段各自的时间轴原点不同
pub struct Segment { pub start_a: u32, pub start_b: u32, pub len: u32, pub sim: f32 }
pub fn find_shared_audio(tracks: &[(FileId, &[AudioWord])], cfg: &AudioMatchConfig)
    -> Vec<(FileId, FileId, Vec<Segment>)>;
```

流程（照抄 VideoCull `sound-search.js`）：
1. 建倒排索引；
2. 每视频按 `WINDOW_WORDS=81`（10 s）、`WINDOW_STEP=40`（5 s）切窗；
3. 窗口内每词查索引，命中投票给 `offset = pos_other − pos_self`；
4. `±VOTE_SPREAD=2` 内票数 ≥ `MIN_VOTES=4` 的偏移成为候选；
5. `±REFINE_WORDS=4` 精修，取**按位一致率** ≥ `MATCH_SIMILARITY`（0.85）的窗口；
6. 合并偏移差 ≤ `MERGE_OFFSET_WORDS=4` 的窗口成段；
7. `EDGE_BLOCK_WORDS=16`、`EDGE_SIMILARITY=0.8` 精修边界；

> **修正（v1.1，实测）**：原第 6 步只做合并、没做边界精修，偏移误差稳定停在
> 3–4.7 s——第一个通过阈值的窗口可能整整晚一个步长（5 s），已经吃掉全部预算。
> 现在按 `EDGE_BLOCK_WORDS` 为粒度向前后各自回填，直到块一致率跌破
> `EDGE_SIMILARITY`。三条必要约束：
> 1. **正向回填必须以「短片的词数」为上界**，否则会越过真实结尾继续吞块；
> 2. **重叠段要互斥去重**，否则同一段音频被报两次、共享长度超过片段本身；
> 3. **两个方向都要搜**：窗口投票只遍历一条轨道，漏检边界取决于走哪边，
>    取块一致率更高的一方（不是取更长的一方）。
8. 丢弃回声（两个视频里都被更长段覆盖 ≥ 80 %）；
9. 过滤：共享占比 < `min_share`（默认 0.40）且不足 5 min 的丢弃。

#### 5.5.2 画面确认

```rust
pub struct VisualVerifyConfig {
    pub burst_lead_ms: u64,      // 400
    pub burst_fps: u32,          // 30
    pub burst_count: u32,        // 25
    pub min_checks: u32,         // 2
    pub confirm_similarity: f32, // 0.90
    pub skip_dark_ratio: f32,    // 0.8
    pub still_max_distance: u32, // 6
}

pub fn verify_pair(
    tools: &MediaTools, a: &Path, b: &Path, offset_ms: u64,
    cfg: &VisualVerifyConfig, cancel: &CancelToken,
) -> Result<VisualVerdict, MediaError>;
```

- 在匹配窗口内取 3 个时刻（0.25 / 0.5 / 0.75），每个时刻在对方视频对应位置取 ±0.4 s、30 fps 共 25 帧；
- 音频只把位置定到约 0.1 s，所以必须 burst 搜索，不能只比单帧；
- 跳过黑帧（≥80 % 像素 ≤ 0x20）与静止帧（相邻检查帧汉明距离 < 6，静止画面证明不了什么）；
- 有效检查点 ≥ 2 且平均相似度 ≥ 0.90 才通过；
- **画面读不出时保留音频判定**（不因解码失败丢结果，VDF 的做法）。

> **修正（v1.1，实测）**：画面确认**只能用于否决「纯 PDQ」配对**，不得否决音频或
> 嵌入已经确认的配对。理由：burst 在音频给出的位置上找画面，而重编码过的片段与
> 源的帧时序并不对齐，画面天然对不上。语料实测中加了这个否决后，全部真片段被否掉，
> 而音频给出的偏移误差只有 9 ms。音频证据在这里强于画面证据。
>
> 另：**burst 必须一次进程取整段**（`-ss` 加 `-frames:v N`），不能对每帧起一个进程。
> 每帧一个进程时，15 对比较要起两千多个进程，确认阶段成为全流程最慢的一环。

#### 5.5.3 聚类与拆链

```rust
pub fn cluster(
    pairs: Vec<PairMatch>,
    sigs: &HashMap<FileId, FingerprintSummary>,
    cfg: &ClusterConfig,
) -> Vec<Group>;
```

- **代表制**：每组维护 representative，新成员必须与代表（或与发起连接的成员）相似
  （防 A~B、B~C 把 C 并进 A）；
- **成员查找必须扫成员表，不能只比对代表**：否则每一端的文件只要不是代表，就会另开
  一个组，同一个簇被拆成 N 个重叠组（实测 1 个真实簇裂成 5 个）；
- **组类型要落库**，不能读时重推：仅凭成员无法区分「包含组」与「相似组」。
- **后处理拆链**：对 ≥3 成员的组构建两两相似度图，迭代剔除「与组内不足一半成员相似」的成员，被剔除者重新聚类；
- 用**位压缩三角矩阵**，避免 n² 布尔数组（VDF DaisyChainSplitter 的教训：大组直接分配失败）。

#### 5.5.4 候选筛选（性能关键）

```rust
pub enum CandidateSource { DurationBucket, AudioIndex, AiSignLsh }
pub fn gather_candidates(...) -> Vec<(FileId, FileId, CandidateSource)>;
```

- **R1–R4**：时长桶即可。
- **R5**：先音频召回（便宜），再对未命中的做 AI（贵）。
- **纯视觉 R5**（无音轨）：只能全对 AI 比较 → 必须限制规模（`pure_visual_max_files`，默认 500），超过则提示分批。

---

## 6. cs-store：存储

### 6.1 数据库位置

```
<data_dir>/ClipSieve/
├── clipsieve.db          # 主库（SQLite WAL）
├── clipsieve.db-wal
├── ai/
│   ├── dinov2-small-int8.onnx
│   └── onnxruntime.dll|so
├── thumbnails/
└── logs/
```

- `data_dir`：Windows `%LOCALAPPDATA`、macOS `~/Library/Application Support`、Linux `~/.local/share`。
- 支持「每盘一份」模式（可移动盘带缓存走）：`<drive>/.clipsieve/clipsieve.db`。

### 6.2 Schema（v1）

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous  = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
-- meta 必须写：schema_version, fingerprint_key, algorithm_version, ffmpeg_version

CREATE TABLE files (
    id              INTEGER PRIMARY KEY,
    path            TEXT    NOT NULL UNIQUE,
    size            INTEGER NOT NULL,
    mtime_ns        INTEGER NOT NULL,
    duration_ms     INTEGER,
    width           INTEGER,
    height          INTEGER,
    fps             REAL,
    codec           TEXT,
    bitrate         INTEGER,
    status          TEXT    NOT NULL,      -- ok|no_audio|decode_failed|missing
    audio_state     TEXT,                  -- ok|silent|repetitive|no_audio|failed
    fingerprint_key TEXT,                  -- 版本键；不匹配则指纹作废
    indexed_at      INTEGER
);
CREATE INDEX idx_files_duration ON files(duration_ms);

CREATE TABLE visual_samples (
    file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    sample_idx  INTEGER NOT NULL,
    ts_ms       INTEGER NOT NULL,
    phash       BLOB    NOT NULL,        -- 32 B (256 bit)
    phash_flip  BLOB    NOT NULL,        -- 32 B
    phash_crop  BLOB,                    -- 32 B，可空
    border_ltrb BLOB,                    -- 8 B: 4×u16
    quality     INTEGER NOT NULL,
    PRIMARY KEY (file_id, sample_idx)
) WITHOUT ROWID;

CREATE TABLE audio_words (
    file_id       INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    words         BLOB    NOT NULL,      -- u32 LE 数组
    words_per_sec REAL    NOT NULL,
    state         TEXT    NOT NULL
);

CREATE TABLE dense_frames (
    file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    frame_idx INTEGER NOT NULL,
    embedding BLOB,                      -- 384 B int8；NULL = 空槽
    PRIMARY KEY (file_id, frame_idx)
) WITHOUT ROWID;

-- schema v4：采样间隔必须落库，不能读时重推（见 8.5 AI 约束 2）
CREATE TABLE dense_grids (
    file_id     INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    interval_ms INTEGER NOT NULL
);

CREATE TABLE pairs (
    a_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    b_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    kind         TEXT    NOT NULL,
    clip_is      TEXT    NOT NULL,       -- 'a' | 'b'
    offset_ms    INTEGER NOT NULL,
    segments     BLOB    NOT NULL,
    visual_score REAL,
    audio_score  REAL,
    ai_score     REAL,
    algorithms   INTEGER NOT NULL,       -- bitflags
    settings_key TEXT    NOT NULL,
    PRIMARY KEY (a_id, b_id)
) WITHOUT ROWID;
CREATE INDEX idx_pairs_kind ON pairs(kind);

CREATE TABLE groups (
    group_id  INTEGER NOT NULL,
    seq       INTEGER NOT NULL DEFAULT 0,            -- schema v3：聚类产出顺序
    file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    role      TEXT    NOT NULL,          -- source|copy|clip
    offset_ms INTEGER,
    kind      TEXT    NOT NULL DEFAULT 'similar',   -- schema v2 新增
    PRIMARY KEY (group_id, file_id)
) WITHOUT ROWID;
```

### 6.2b 比对阶段（v0.2.0 复核修正）

**音频候选必须先裁剪。** `find_shared_audio` 原来对全部可用文件两两比对，并且每个
配对正向、反向各走一遍窗口投票：一千个文件就是五十万对、一百万次走查，是唯一随库
规模爆炸的一段。现在 `audio_candidates` 用倒排索引采样查询，逐词核对同行位置
（哈希桶碰撞不能算作共享词），只把共享采样词够多的配对送进投票，并用 `audio.max_pairs`
封顶后 warn。采样步长必须避开 `index_step` 的整数倍：三者对齐时片段只落在一个余数类，
候选集直接空掉。

**指纹按时间戳配对。** `count_matches` 原按索引 zip 两个样本表。采样点是各自时长的
比例，一个丢了片头的副本会在不同比例上取帧，索引配对于是拿 A 的第一帧比 B 的第二帧，
真副本被判成不相关。现在每个样本取另一侧时间最近的可用样本，容差取两侧较大间隔的一半。

**报告与库的 shared 必须一致。** `groups` 表不存共享区间，`build_report` 从 pairs 反推；
GUI 的 `LibraryView::build` 用同一规则。两边各写一套会让「刚比完导出」和「重启后导出」
给出不同的 JSON。

### 6.3 缓存版本化（强制）

```rust
pub fn fingerprint_key(cfg: &Config, ffmpeg: &FfmpegVersion) -> String;
pub fn settings_key(cfg: &Config) -> String;
```

- `fingerprint_key` 变化 → 所有指纹重算（不清表，只标记失效）。
- `settings_key` 变化 → `DELETE FROM pairs` + `DELETE FROM groups`。这一步必须真的执行：
  `replace_pairs` 把 key 写进 `pairs.settings_key`，`run_compare` 在开跑前读 `meta['settings_key']`
  与当前 key 比对，不等就先清空。只写不读会让“改了阈值却仍显示旧结论”变成静默 bug。
- `settings_key` 必须覆盖**比对阶段读到的每一个阈值**：音频窗口/步长/票距/细分块/归并容差/
  候选裁剪参数，AI 的命中阈值/法定人数/容差/覆盖率/帧间隔，以及 `match` 段的聚类与确认参数。
  v1 只盖了三分之一，其余旋钮改了不失效。
- **ffmpeg 版本必须进 key**：VideoCull 记录过 FFmpeg 从 2018 版升到 9.0.2 后，同文件 pHash 相似度掉到 62–94 % 的事故。

`pairs` 行里存了 `segments`，`groups` 行里没有：组的共享区间在读取时从 pairs 反推。
`build_report` 与 GUI 的 `LibraryView::build` 必须用同一套反推规则，否则「刚比完导出」与
「重启后导出」会给出两份不一致的 JSON。

### 6.4 写入策略

- 批量 `INSERT` 用事务，每 500 行提交一次；
- 扫描中每 `store.checkpoint_secs`（默认 30 s）执行一次
  `PRAGMA wal_checkpoint(PASSIVE)`，防崩溃丢全部。定时器在 `run_scan` 的接收循环里，
  由 `recv_timeout(100ms)` 的超时分支触发；不收事件时也在走，所以长文件解码期间同样会落盘。
  扫描结束时再补一次；
- 失败记录也要写（`status=decode_failed`），否则每次重扫重蹈覆辙。
  `store.retry_failed = true` 是唯一的重试开关：默认关闭，因为一个满是坏文件的目录
  每次扫描都要付一整轮 ffprobe 的代价；
- 缓存判定必须同时看 **大小 + mtime + fingerprint_key**。只看大小会漏掉原地重编码：
  一个恰好等长的文件会永远命中旧指纹。失败行同样按大小 + mtime 缓存，文件被改写后自动重试；
- `dense_grids` 与 `dense_frames` 必须在**同一个事务**里写：分两次写会出现「有间隔、无帧」
  的文件，读回时 timeline 为空而间隔非零，所有基于它的偏移静默错位。
- 迁移必须在**一个事务**里跑完。中途失败的 `ALTER TABLE ADD COLUMN` 不可重入，
  留下半迁移的库下次启动会永久卡在同一处；读 `meta` 时只把「无此行」当版本 0。
- 删除文件时**只清掉涉及它的 pairs 和 groups**，不整表清空。清空意味着删一个坏副本
  就要重跑整库比对；只剩一个成员的组一并删除，它已经描述不了任何关系。

---

## 7. 并发与流水线

### 7.1 线程模型

```
┌─────────────┐   paths    ┌──────────────┐  samples  ┌──────────────┐
│  Walker     │──────────▶│ Probe/Hash   │──────────▶│  Store       │
│ (1 thread)  │            │ (rayon, N)   │            │ (1 thread)   │
└─────────────┘            └──────────────┘            └──────────────┘
                                  │ rgb224
                                  ▼
                           ┌──────────────┐
                           │ EmbedWorker  │  ← 单线程 ONNX 推理
                           │ (1 thread)   │
                           └──────────────┘
```

- **解码并行、推理串行**：ONNX session 不是线程安全的，且推理是 CPU 密集；解码 worker 通过**有界队列**（容量 256）提交帧，满了就阻塞（背压）。
- 队列满时解码 worker 阻塞是**期望行为**，不要用无界队列（会 OOM）。
- 推理失败 → 置 faulted，**继续 drain 队列**（丢弃），否则解码 worker 永远阻塞（VDF EmbeddingPipeline 的教训）。

### 7.2 取消

- 所有长循环每 N 次迭代检查 `CancelToken`；
- 子进程在 cancel 时立即 kill；
- 取消后**已算完的指纹要保留**（写库），下次续算。

### 7.3 进度

```rust
pub trait ProgressSink: Send + Sync {
    fn report(&self, p: Progress);
}
// GUI: crossbeam channel + ctx.request_repaint()
// CLI: indicatif 或 stderr
```

- 进度事件**限流**（≥ 100 ms 一次），否则 GUI 重绘把 CPU 吃光；
- 每个 stage 单独计数，UI 要能显示「当前阶段 + 当前文件 + ETA」。

---

## 8. cs-gui：egui 0.38 + eframe

### 8.1 关键事实（务必先读）

**eframe 0.38 的 `App` trait 签名是**：

```rust
pub trait App {
    /// 必需方法
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame);

    // 可选
    fn logic(&mut self, ctx: &egui::Context, frame: &mut Frame) {}
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {}
    fn on_exit(&mut self, _gl: Option<&glow::Context>) {}
}
```

- **不是**旧版的 `fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame)`。
- 启动入口：

```rust
fn main() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ClipSieve",
        native_options,
        Box::new(|cc| Ok(Box::new(ClipSieveApp::new(cc)))),
    )
}
```

- `AppCreator` 返回 `Result<Box<dyn App>, DynError>`，闭包里要 `Ok(Box::new(...))`。
- 根 `ui` 没有 margin/背景，需要自己包 `egui::CentralPanel` 或 `egui::Frame::central_panel`。
- 加缩略图前先调 `egui_extras::install_image_loaders(cc.egui_ctx)`。

### 8.2 模块划分（已实现）

```text
crates/cs-gui/src/
  lib.rs         crate 文档 + 模块导出
  main.rs        进程入口：读配置、eframe::run_native
  theme.rs       设计令牌：调色板、字号阶、控件度量、ThemeChoice
  icons.rs       22 个 Lucide 风格线性图标，painter 手绘（无字体、无 emoji）
  engine.rs      唯一接触 pipeline 的地方：worker 线程 + 有界命令/事件通道
  model.rs       数据库投影：Page / Filter / SortKey / FileEntry / GroupView / PairView
  state.rs       窗口数据：AppState、TaskState、Dialog、HistoryEntry
  session.rs     会话持久化：Session + SessionWriter（节流写盘、原子替换）
  config.rs      配置文件定位与读写（与 CLI 用同一套路径规则）
  components.rs  共享控件：徽章、卡片、时间轴、缩略图缓存、虚拟列表、确认弹窗、行与瓦片
  shell.rs       窗口骨架：工具栏、导航栏、详情面板、状态栏、错误横幅
  pages.rs       六个页面：任务、重复、相似、片段、历史、设置
  app.rs         装配层：事件排空、布局、快捷键、动作分发、配置与会话同步
```

依赖方向：`cs-gui` 只用 `cs-core` / `cs-pipeline` / `cs-store` 的类型与查询，
不链接 ffmpeg、ONNX 或 SQLite 的实现。

### 8.3 布局约定（面板顺序与尺寸）

```rust
egui::Panel::top("toolbar").exact_size(TOOLBAR_HEIGHT).show(ui, ..);
egui::Panel::bottom("status").exact_size(STATUS_HEIGHT).show(ui, ..);
egui::Panel::left("nav").exact_size(NAV_WIDTH).show(ui, ..);          // 176
egui::Panel::right("detail").default_size(DETAIL_WIDTH)                 // 300
    .min_size(DETAIL_MIN_WIDTH)                                        // 240
    .size_range(DETAIL_MIN_WIDTH..=DETAIL_MAX_WIDTH)                   // 240..=520
    .show(ui, ..);
egui::CentralPanel::default().show(ui, ..);        // 必须最后
```

- 0.38 把 `SidePanel` / `TopBottomPanel` 合并为 `egui::Panel::{left,right,top,bottom}`；
  尺寸用 `exact_size` / `default_size` / `size_range`，没有 `exact_width` 与 `exact_height`。
- 面板**必须**在 `CentralPanel` 之前声明，否则不会从父 Ui 里划走宽度。
- 详情面板要给 `min_size`：面板会记住上一帧的尺寸，窗口短暂变窄时存下的几像素宽度
  会让详情文本被裁一整轮会话。
- 宽度常量集中在 `theme`：`NAV_WIDTH` 176、`DETAIL_WIDTH` 300、`DETAIL_MIN_WIDTH` 240、
  `DETAIL_MAX_WIDTH` 520。导航栏按「最长的页名 + 计数」定宽，不是按目录名——它是骨架，
  多一个像素就少一个像素给内容。

### 8.3b 列表行与详情栏的排版约束（v0.1.1 修正）

三条规则，任何列表行或详情卡片都适用。它们都是「看起来只是没对齐、实际是布局算错」
那一类问题，改回去一定会复发：

1. **右侧元数据先量宽、再让左侧文字缩进剩余宽度。**
   `file_row` 的签名带 `trailing_width`，调用方用 `caption_width(ui, text)` 实测后传入。
   旧实现把尾列画在 `rect.right() - 220.0` 这块固定区域上，而文字块按整行宽度排，
   文件名一长就从尾列底下穿过去。规则：**任何右侧浮动内容都必须先从左侧让出宽度**，
   而不是靠层级覆盖。
2. **选中底色与行矩形之间要留 4 px 内缩**（`theme::ROW_INSET`）。
   底色贴着滚动区边缘会被读成分隔线，压到卡片边框上则像被裁掉一块。
3. **详情栏的键值两列并排、预览高度封顶。**
   16:9 预览按面板宽度等比放大时一次就吃掉 180 px，五个键值各占一行再吃掉 84 px，
   匹配列表被挤到折叠线以下，每看一个文件都要滚。现在预览封顶 `DETAIL_PREVIEW_H = 132`，
   键值改 `pair_kv` 成两列，指纹计数合成一行句子，匹配卡片压成三行。

导航栏底部的「扫描目录」用与页条目相同的两列（`NAV_ICON_X = 20` / `NAV_LABEL_X = 36`），
并放进自己的 `ScrollArea`：目录多时不再把整个导航栏撑出窗口。

4. **选中底色必须覆盖整行高度，内缩只做横向。**
   上一版纵向也内缩了 2 px，相邻卡片各露出 2 px，选中范围看起来是错位的。现在纵向
   铺满 `ROW_HEIGHT`，横向内缩 `ROW_INSET`；内容再统一让 `ROW_CONTENT_PAD`，否则行尾的
   百分比会贴着色块边缘，像被挤出去。
5. **行内两行文字用绝对矩形排版，不是嵌套布局。**
   文件名行 18 px、元数据行 15 px、间距 2 px，合成 35 px 后在 `ROW_HEIGHT` 里居中；
   两块的 rect 一开始就定死，元数据不可能被上一行的行高推到色块外面。

### 8.3c 面板可见性与设置重置

- **详情面板只在库页面出现**（`Page::shows_detail()`）。旧逻辑是「库页面 **或** 有选中文件」，
  所以点过一个视频之后，面板会跟着用户进「设置」和「扫描历史」并且再也关不掉。可见性
  是页面的属性，不是选择的属性。
- **设置页表头右侧有「恢复默认值」**：`config::reset_to_defaults` 用 `Config::default()`
  覆盖全部参数，但**保留仍然存在的组件路径**（ffmpeg / ffprobe / onnxruntime / 模型）——
  路径描述的是文件在哪，不是用户偏好；清掉它等于让已装好的组件静默失效。失效的路径
  会被丢弃，再交给 `adopt_downloaded` 去数据目录里重新认领。
- **图标用几何路径手绘，位置按墨迹算**。`icons::ink_bounds` 取 galley 的实际绘制框：
  行框含 ascent/descent 与 leading，按行框居中会把中文标签顶到按钮上半部，按墨迹居中
  才和旁边的图标在同一条光学线上。`labeled_button`、`badge`、缩略图角色胶囊都走它。
- **缩略图卡片只画一次底色**。旧实现先铺满整块 `surface_raised`，再让缩略图自己的
  raised 矩形盖上去，可见的灰底只剩文字条，看起来像两个宽度不同的方块叠在一起。
  现在整块画一次、缩略图裁进内边距、文字按 `text_rect` 截断在卡片内。
- **工具栏不再重复写产品名**：标题栏和任务栏已经有 `ClipSieve`，工具栏里再写一遍吃掉
  三分之一宽度并把按钮推离左边缘。筛选按钮也从工具栏移除——每个库页面搜索框旁都有
  一个，同一屏两个按钮开同一个弹层是多余的那一个。**工具栏的搜索框同样移除**：它和
  页面搜索框绑定的都是 `state.search`，打字会互相镜像，同一屏两个框做同一件事。
- **水平内边距全窗统一为 `theme::PANE_PAD_X = 12`**（工具栏、状态栏、错误条、详情栏、中央区）。
  之前分别写 10/12，中央页内容边和详情内容边看起来对不齐。
- **卡片里不能再叠加 `add_space`**：`ui.horizontal` 自带 `item_spacing.x`，再显式 `add_space(8)`
  会让这一行比卡片宽 8px；`Frame` 会绕着溢出的内容长大，于是卡片右边距 18px、左边距 10px。
  需要让两栏均分时用 `(available - item_spacing.x) / 2`，把间距算进去而不是加出来。
- **刷新图标按几何算箭头**：300° 圆弧终点的切向 `(-sin, cos)`，箭头两臂从切向旋转 ±32°。
  硬编码一个右上角的箭头配上落在左下的弧，看起来就是没画完的圆。
- **子进程必须 `CREATE_NO_WINDOW`**。GUI 是 `windows_subsystem = "windows"`，自身没有
  控制台；从没有控制台的进程启动控制台子进程，Windows 会**新建**一个控制台窗口，于是
  每次 probe / 缩略图 / 预览都会闪一下黑框。旗标不影响 stdout 管道，`cs-media::proc`
  与 `version::banner` 统一走 `hide_console`。

### 8.4 状态与任务

状态是一个扁平结构而不是状态机枚举：界面在扫描进行时仍然要能看结果、改设置、
浏览历史，用一个 `AppState` 加一个 `Option<TaskState>` 比穷举状态转移更贴近实际用法。

```rust
pub struct AppState {
    pub cfg: Config,
    pub library: LibraryView,     // 数据库投影
    pub page: Page,
    pub view: ViewMode,
    pub filter: Filter,
    pub sort: SortKey,
    pub selection: HashSet<FileId>,
    pub focus: Option<FileId>,
    pub task: Option<TaskState>,  // 有值即忙
    pub history: Vec<HistoryEntry>,
    pub dialog: Dialog,
    pub images: ImageCache,
    // …
}

pub struct TaskState {
    pub kind: TaskKind, pub stage: Stage,
    pub done: u64, pub total: u64,
    pub paused: bool, pub stopping: bool,
    pub started: Instant,
    // …
}
```

**规则**：UI 只读状态，所有变更由引擎事件驱动；UI 线程绝不阻塞等待引擎。

### 8.5 事件与命令

```rust
pub enum Command {
    Scan { roots: Vec<PathBuf> }, Compare, Reload,
    Export { path: PathBuf },
    Delete { files: Vec<PathBuf>, ids: Vec<u64> },
    Configure(Box<Config>),      // 设置页编辑后推给引擎
    SetPaused(bool), Cancel,
    Preview { path, ts_ms, width, height },
    Thumbnail { path, ts_ms, width, height },
}

pub enum Event {
    Stage(Stage), Progress { stage, done, total },
    Planned { found, cached, unreadable, groups, workers },
    Started { path },            // 开始解码，不计入完成
    Stored { total, path }, FileFailed { path, error },
    ScanDone(ScanReport), CompareDone(CompareReport),
    Library(Arc<FullLibrary>),
    Preview { .. }, Thumbnail { .. },
    Exported { .. }, Deleted { .. }, Failed(String), Idle,
}
```

- 两条通道都**必须有界**：`bounded(32)` 命令、`bounded(256)` 事件。无界通道在引擎
  落后时会把内存吃光；有界通道让 UI 在队列满时干脆丢掉请求。
- UI 首帧把 `egui::Context` 交给引擎（`Engine::attach`），引擎每发一个事件就
  `request_repaint`。**少了这一步，缩略图、进度和结果都要等用户动鼠标才出现。**
- `run_scan` / `run_compare` 是同步函数；引擎另开一个转发线程把 `RunEvent` 翻成
  `Event`，这样「已入库」与「已完成」的先后顺序和 pipeline 内部一致。
- `FileStarted` 必须映射成 `Started` 而不是 `Stored`。混用会让进度条把同一个文件
  数两次，进度条跑到 100% 而任务还没结束。
- 预览用的 `MediaTools` 在引擎线程里缓存成 `Previewer`，配置变化时丢弃重探。
  每次缩略图都重新 `discover()` 等于每帧跑两个子进程读版本号，滚一个分组就能把 CPU 吃满。

### 8.6 页面

| 页面 | 内容 | 排序维度 |
|---|---|---|
| 扫描任务 | 目录列表、进度条、阶段、ETA、计划/缓存/线程/失败计数 | — |
| 重复视频 | 分组卡片，源文件在首，成员行或缩略图网格 | 时长、大小、相似度、文件名 |
| 相似视频 | 同上，按 `RelationKind::Similar` 过滤 | 同上 |
| 重复片段 | 每对一个卡片：双轨时间轴 + 两列文件 + 偏移/共享/覆盖率 | — |
| 扫描历史 | 本次会话的运行记录 | 时间倒序 |
| 设置 | 主题、视图、阈值、AI 开关、存储路径 | — |

**重复视频页按 pair 判定组别，不看 `groups.kind`。** 聚类只存一个 kind，
一个同时含整段副本和片段的簇会被标成 `sub_clip`，只看 kind 会让整段副本凭空消失。
判据：组内任意两个成员之间存在 `identical` / `same_content` / `flipped` / `cropped` 的
pair，就把这一组算作整段重复。

### 8.7 时间轴控件（本项目的核心 UI）

```rust
pub struct TimelineRow {
    pub label: String,
    pub color: Color32,
    pub segments: Vec<TimeRange>,
    pub full: bool,          // 源自身那一行画满整条
}

pub fn timeline(ui, height, total_ms, rows: &[TimelineRow], palette) -> Response;

/// 两条独立时间轴：上排源、下排片段。
pub fn dual_timeline(ui, top_ms, bottom_ms, top_seg, bottom_seg, colors, palette) -> Response;
```

要求：
1. **必须**画刻度，自适应：`≤60 s` 每 5 s，`≤1 h` 每 1 min，否则每 10 min。
2. `dual_timeline` 两条轴各自独立。片段页的两条时间轴原点不同，同一段内容在两轴上
   位置本来就不同；共用一把尺子画就看不出偏移。
3. 全部 `ui.painter()` 手绘，不给每个刻度分配 widget（一小时片子有几百个刻度）。

### 8.8 缩略图与缓存

```rust
pub struct ImageCache {
    thumbnails: HashMap<(PathBuf, u64), (egui::TextureHandle, Vec2)>,
    previews:   HashMap<(PathBuf, u64), (egui::TextureHandle, Vec2)>,
}
```

- 取帧走 `cs-pipeline::preview_thumbnail`（96×54 JPEG）与 `preview_frame`（320×180 RGB24），
  由引擎线程调 ffmpeg，UI 线程只收字节。
- **纹理句柄必须由缓存独占持有。** 克隆 `TextureHandle` 交出去是 bug 不是拷贝：
  克隆体的析构会释放 GPU 纹理，图片在画完那一帧就被销毁，表现为永远只有占位符。
  对外只给 `egui::load::SizedTexture`（纯数据）。
- 请求去重：同一 (path, ts) 在 10 秒（缩略图）/ 5 秒（预览）内不重复发；
  解不出来的文件不会每帧重试。

### 8.8b 长列表虚拟化

`egui::ScrollArea::show_rows` 只适合定高行；分组卡片的高度随成员数、展开状态和网格模式变化，
所以 `components::VirtualList` 自己做了一套：

- 每张卡片按稳定 key（分组号 / pair 序号）记录**实测高度**；
- 首帧用估计值（分组 180 px、pair 260 px），画完立刻测量并写回；
- 只绘制与 viewport 相交的卡片，高度变化时 `request_repaint` 让偏移重算。

没有这一层，一个三百组的结果集会每帧为每组发缩略图请求——列表越滚越卡，而且请求本身
就是子进程。分组卡片与片段卡片都在用这套。

### 8.8c 会话与配置持久化

窗口记住的东西分两处：

| 文件 | 内容 | 写入时机 |
|---|---|---|
| `clipsieve.toml`（可执行文件旁，或 `CLIPSIEVE_CONFIG`） | 全部算法与存储参数 | 设置页改动后 700 ms 防抖 + 退出时补写 |
| `<data>/session.json` | 扫描目录、当前页、视图、排序、筛选、主题、详情栏宽度、运行历史 | 变化后 750 ms 节流 + 退出时补写 |

- **设置页没有保存按钮**：拖动滑块的每一帧都要立刻生效，否则滑块是装饰品。配置因此
  分两路——引擎立刻收到新配置，文件等拖动停下再写。
- `Session` 带 `version`：比当前版本新的文件整体忽略并提示，而不是读一半再写回，
  否则用新版写下的字段会被旧版静默丢弃。
- 写盘走「临时文件 + rename」，窗口在写一半时被杀不会留下截断的 JSON。实现收敛在
  `cs_core::fsx::write_replacing`，`session.json`、`clipsieve.toml` 与导出报告共用一份：
  配置文件被截断比会话更重——下次启动解析失败会退回默认值再写回，用户设置全丢。**rename 失败要降级**：
  Windows 上 `MoveFileEx` 带替换标志时，目标带只读属性、或被扫描器/备份工具短暂占用会返回
  `Access is denied`（os error 5），可文件本身明明可写。`session::write_replacing` 在 rename
  失败时先清只读属性重试，再退回直接写目标文件（直接写不需要目标文件的删除权限）。写失败
  不清 `dirty` 标志，下个间隔自动重试，不会静默丢掉这次改动。
- 会话文件首帧就写一次，用户第一次启动后就能找到它。
- 添加目录有两条路：原生目录对话框（另起线程 + 轮询，不能同步等待）和**把文件夹拖进窗口**。
  拖进来的是文件时取它的父目录——只扫描用户随手抓的那一个文件从来不是他的本意。
- 快捷键：`Ctrl+1`…`Ctrl+6` 按导航栏顺序切页，`Ctrl+F` 聚焦搜索框，`F5` 重载库，
  `Ctrl+O` 添加目录，`Ctrl+S` 导出，`Delete` 删除选中，`Esc` 清空选择并关闭弹层。
- **筛选面板由库页面自己画**，紧跟在 `library_toolbar` 搜索行下面（蓝框位置），
  不是 `app.rs` 里工具栏下方的 top 面板（红框位置）：那一版在导航栏与页头之上，读起来
  像窗口外框而不是库视图的一部分。筛选按钮也只在页面搜索框旁，工具栏里不再重复。

### 8.8d 外部组件的按需下载

程序本体**不内置** ffmpeg、ONNX Runtime 与 DINOv2 模型：三者体积大、各自有独立许可与
更新节奏，打进 exe 会让仓库无法单独重建，用户也被锁在打包时的那个版本。设置页
「外部组件」一栏为每个组件提供「下载并配置」：

| 组件 | 来源 | 安装位置 | 大小 |
|---|---|---|---|
| FFmpeg | gyan.dev essentials zip | `<data>/tools/{ffmpeg,ffprobe}.exe` | 约 120 MB |
| ONNX Runtime | GitHub microsoft/onnxruntime v1.32.0 win-x64 zip | `<data>/ai/onnxruntime.dll` | 约 20 MB |
| DINOv2 模型 | `huggingface.co/onnx-community/dinov2-small` 的 `onnx/model.onnx` | `<data>/ai/dinov2-small-int8.onnx` | 约 88 MB |

要点（`cs-pipeline::components`，GUI 只经 `Command::Download` 触发）：

- **下载走独立线程**，不占引擎循环：下载期间预览、扫描、取消命令都要照常被服务。
  进度经 `Event::DownloadProgress` 回报，引擎每次发事件都会 `request_repaint`。
- **可断点续传**：写 `<目标>.part`，连接断了用 `Range: bytes=N-` 续；服务器不认
  Range 回 200 就从头写；只有收到的长度等于声明长度才 rename 到正式文件名。
  未完成的 `.part` 永远不会被当成已安装。
- **超时按"读空闲"算**，不设整体 body 截止时间：88 MB 在慢线上要几分钟，但 socket
  静默 45 秒必须判定为断线并进入重试（最多 5 次，指数退避）。
- **zip 按 basename 找条目**：压缩包顶层目录带版本号，路径每个版本都变，文件名不变。
- **下载完自动写配置**：`media.ffmpeg_path` / `ai.runtime_path` / `ai.model_path`，
  AI 两个组件都就位才自动打开 `ai.enabled`。
- **启动时补认领**：配置加载后若路径为空或失效，去数据目录找已下载的文件（见
  `config::adopt_downloaded`）——配置文件写失败或被重置也不至于让用户重下。
- 代理读取 `ALL_PROXY` / `HTTPS_PROXY` / `HTTP_PROXY`（`ureq::Proxy::try_from_env`），
  与 curl 等工具一致。

### 8.9 GUI 性能与正确性红线

| 红线 | 原因 |
|---|---|
| 不在 `ui()` 里做 IO / 解码 / 哈希 | 每帧调用，会卡死 |
| 不在 `ui()` 里 lock 引擎状态超过 1 ms | 同上 |
| 纹理句柄只由缓存持有 | 克隆即释放，缩略图永远不显示 |
| 事件通道必须有界 | 引擎落后时内存失控 |
| 引擎发事件必须 `request_repaint` | 否则界面停在旧帧，缩略图与进度不动 |
| 侧面板必须在 `CentralPanel` 之前声明 | 否则不会从父 Ui 划走宽度 |
| 可调宽面板必须给 `min_size` | 记住窄窗口下存下的尺寸会把内容裁掉 |
| 进度事件限流 ≥ 100 ms | 否则重绘吃满 CPU |
| 长列表必须虚拟化 | 否则每帧为每张卡片发缩略图请求 |
| 预览工具必须缓存 | 否则每帧重新 discover ffmpeg（两个子进程） |
| 文件选择对话框不能同步等待 | 原生对话框会阻塞，必须另起线程 + 轮询 |

### 8.10 本地验证方法（踩过的坑）

**不要用 `PrintWindow` 或 `CopyFromScreen` 截 GPU 渲染的 egui 窗口来判断界面状态。**
`PrintWindow` 对 wgpu/glow 表面返回的是旧后备缓冲，看起来像「面板没渲染」，
实际界面完全正常。本轮就因为这份假证据把正常的详情面板当成 bug 反复「修」。
本地验证请直接看窗口，或用 `__screenshot` 特性。

另外注意坐标约定：`SetCursorPos` 用屏幕坐标，窗口外框含标题栏与阴影，
拿窗口内坐标去点击会整体下移约 90 px。

---

## 9. 参数表（默认值必须与代码一致）

### 9.1 采样与视觉

| 参数 | 默认 | 范围 | 说明 |
|---|---|---|---|
| `sample_count` | 5 | 1–20 | 每视频采样点数 |
| `sampling_window` | 0.05–0.95 | — | 采样区间，避开首尾 |
| `max_sampling_duration_s` | 0 | 0–∞ | >0 时只取前 N 秒 |
| `pdq_min_quality` | 50 | 0–100 | 低于此质量的帧不参与匹配 |
| `duration_tolerance_pct` | 20 | 0–100 | 时长分桶容差 |
| `min_matching_samples` | 0.6 | 0–1 | 判 R1 所需样本比例 |
| `compare_flipped` | true | — | R3 开关 |
| `match_black_bars` | true | — | R2 开关 |
| `border_line_max_luma` | 24 | 0–255 | 暗行阈值 |
| `border_min_lines` | 3 | 1–32 | 最少暗行数 |
| `border_max_asymmetry` | 1 | 0–8 | 上下/左右允许差 |
| `border_min_picture_share` | 0.3 | 0–1 | 裁完剩余画面占比下限 |

### 9.2 音频

| 参数 | 默认 | 说明 |
|---|---|---|
| `audio_sample_rate` | 11025 | 固定 |
| `audio_frame_size` | 4096 | 固定 |
| `audio_hop_size` | 1365 | 固定（≈8.077 词/秒） |
| `audio_silent_zero_share` | 0.5 | 零词占比 → Silent |
| `audio_repetitive_distinct_share` | 0.2 | 不同词占比下限 |
| `index_step` | 4 | 倒排索引抽样步长 |
| `common_word_share` | 0.01 | 高频词丢弃阈值 |
| `window_words` | 81 | 10 s 窗口 |
| `window_step` | 40 | 5 s 步长 |
| `vote_spread` | 2 | 投票容差（词） |
| `min_votes` | 4 | 最少票数 |
| `refine_words` | 4 | 偏移精修范围 |
| `match_similarity` | 0.85 | 窗口**按位**一致率（不是整词相等率） |
| `merge_offset_words` | 4 | 段合并偏移容差 |
| `edge_block_words` | 16 | 边界精修块 |
| `edge_similarity` | 0.8 | 边界精修阈值 |
| `min_share` | 0.40 | 共享占比下限 |
| `common_limit` | 25 | 出现在 >N 个视频里的声音不搜 |
| `long_shared_secs` | 300 | 共享超过此长度无条件保留 |

### 9.3 AI

| 参数 | 默认 | 说明 |
|---|---|---|
| `enabled` | false | AI 总开关 |
| `input_side` | 224 | DINOv2 输入边长 |
| `dimensions` | 384 | 嵌入维度 |
| `max_batch` | 16 | 推理批大小 |
| `intra_threads` | min(cores/2, 8) | ONNX 线程数 |
| `hit_percent` | 0.89 | 单帧命中阈值 |
| `min_consistent_hits` | 自适应 3–8 | 见 5.3.6 |
| `offset_tolerance_secs` | 30 | 偏移一致性容差 |
| `max_frames_per_file` | 400 | 单文件帧上限 |
| `base_interval_secs` | 5 | 片段采样间隔 |
| `overlap_ratio` | 0.33 | 网格重合率估计（算 min_hits 用） |
| `pure_visual_max_files` | 500 | 无音轨时允许全对比较的文件数 |

### 9.4 画面确认

| 参数 | 默认 | 说明 |
|---|---|---|
| `burst_lead_ms` | 400 | 每时刻前后搜索范围 |
| `burst_fps` | 30 | burst 采样帧率 |
| `burst_count` | 25 | burst 帧数 |
| `min_checks` | 2 | 最少有效检查点 |
| `confirm_similarity` | 0.90 | 画面确认阈值 |
| `skip_dark_ratio` | 0.8 | 黑帧判定 |
| `still_max_distance` | 6 | 静止帧判定（汉明） |

---

## 10. 测试

### 10.1 单元测试（每个 crate 必须有）

| crate | 必测 |
|---|---|
| cs-core | 默认值断言、TimeRange 运算、CancelToken |
| cs-media | 命令拼装（mock 断言 argv）、超时、无音轨识别、路径含空格/中文 |
| cs-fingerprint | chroma 词对已知正弦波的输出、PDQ 对固定 32×32 输入的稳定性、黑边检测、snap_to_frame |
| cs-ai | cosine 的 clamp、signature_bound ≈ 93、偏移投票（构造合成时间线） |
| cs-index | 倒排索引召回、时长桶边界 |
| cs-match | 段合并、回声抑制、拆链、代表制 |
| cs-store | schema 迁移、版本键失效、事务回滚 |

### 10.2 集成测试

- **ffmpeg 依赖测试**用 `#[ignore]` 标记，CI 里单独跑；
- `testdata/mini/` 下 3 个 5 s 小视频（生成脚本入库，二进制不入库）。

### 10.3 合成语料（必须入库生成脚本）

```bash
# testdata/gen.sh —— 从 source.mp4 生成 6 类变体
SRC=source.mp4
ffmpeg -i $SRC -vf "crop=iw*0.8:ih*0.8"        crop.mp4
ffmpeg -i $SRC -vf "hflip"                      hflip.mp4
ffmpeg -i $SRC -c:v libx264 -crf 28 -s 640x360  reencode.mp4
ffmpeg -ss 60  -t 30 -i $SRC -c copy            trim_60_30.mp4
ffmpeg -ss 600 -t 15 -i $SRC -c copy            trim_600_15.mp4
ffmpeg -i $SRC -vf "pad=iw:ih*1.25:0:(oh-ih)/2" letterbox.mp4
```

**验收脚本**：`cargo test --test acceptance` 读 `testdata/expected.json`，断言召回 / 偏移 / 段长。

### 10.4 基准

```rust
// crates/cs-fingerprint/benches/chroma.rs  —— 1 h 音频 → 词序列，断言 ≤ 3 s
// crates/cs-ai/benches/vote.rs             —— 360×60 时间线投票，断言 ≤ 50 ms
```

---

## 11. 里程碑

### P0 骨架（1–2 天）

- [ ] workspace + 10 个 crate 空壳，`cargo check` 通过
- [ ] `cs-core`：全部类型 + `Config::default()` + 默认值测试
- [ ] `cs-media`：`discover()` + `probe()` + 看门狗
- [ ] `cs-store`：schema 建表 + 迁移框架
- [ ] `cs-cli`：`clipsieve probe <path>` 能打印时长/分辨率

**完成定义**：`cargo test` 全绿；`clipsieve probe` 对 3 个测试文件正确。

### P1 整段重复（R1–R4）

- [ ] PDQ 实现 + 镜像 + 黑边
- [ ] 采样抽帧 + 帧对齐
- [ ] 时长分桶 + 逐样本比较
- [ ] 聚类 + 拆链
- [ ] `clipsieve scan` + `clipsieve compare` + JSON 输出

**完成定义**：合成语料 R1–R4 召回 ≥ 0.90，FPR ≤ 0.01。

### P2 片段包含（R5，核心）

- [ ] chroma 词 + 倒排索引 + 偏移投票
- [ ] 段合并 / 边界精修 / 回声抑制
- [ ] 画面 burst 确认
- [ ] `cs-ai`：ONNX 接入 + 稠密采样 + 偏移投票
- [ ] 自适应 min_hits + 网格对齐

**完成定义**：15 s / 90 s / 5 min / 40 min 片段全部召回，偏移误差 ≤ 5 s。

### P3 GUI

- [ ] eframe 0.38 应用骨架（`fn ui`）
- [ ] 文件夹面板 + 扫描/取消 + 进度
- [ ] 结果列表（虚拟化）+ 分组卡片
- [ ] 时间轴控件 + 缩略图
- [ ] 设置面板（第 9 章全部参数）

**完成定义**：能完成「加文件夹 → 扫描 → 看片段结果 → 看时间轴」全流程。

### P4 打磨

- [ ] near-miss 二次校验
- [ ] 失败缓存、断点续扫
- [ ] 导出 CSV / JSON
- [ ] 播放器联动（可选）
- [ ] 性能优化（单进程多输出抽帧）

---

## 12. 编码规范

### 12.1 必须

- `#![forbid(unsafe_code)]` 除 `cs-media`（若需要）外全部 crate；
- 所有 `pub` 项写 rustdoc，含 `# Errors` 与 `# Panics`；
- 错误用 `thiserror` 枚举，**不用 `String` 当错误**；
- 日志用 `tracing`：`info` 只打阶段变化，`debug` 打每文件，`trace` 打每帧；
- 路径处理用 `Path` / `PathBuf`，**禁止 `to_string_lossy()` 后拼命令**（中文路径会炸）；
- 传给 ffmpeg 的路径用 `OsStr`，Windows 长路径加 `\\?\` 前缀（`dunce` 或 `std::fs::canonicalize` 的扩展前缀）。

### 12.2 禁止

- `unwrap()` / `expect()` 在库代码（测试除外）；
- `println!`（用 `tracing`）；
- 在 `ui()` 里做 IO；
- 无界 channel / 无界 Vec 缓存帧；
- 硬编码绝对路径。

### 12.3 提交

- 每个里程碑一个 PR；
- PR 描述必须写：改了什么、怎么验证的、有没有偏离本文档；
- **不自动 commit / push**，除非用户明确要求。

---

## 13. 已知风险

| # | 风险 | 表现 | 对策 |
|---|---|---|---|
| 13.1 | ffmpeg 版本差异 | 同文件不同版本解码不同 → 指纹不一致 | 版本进 `fingerprint_key`；升级强制重算 |
| 13.2 | PDQ 实现偏差 | 自写版与 Meta 参考实现不一致 | 用官方测试向量校验；不一致就换 `threatengine` |
| 13.3 | 采样网格错位 | 片段帧落在源帧之间，命中率掉 2/3 | 5.3.5 的整数倍策略；验收脚本专门测 |
| 13.4 | ONNX 运行时缺失 | 首次用 AI 直接崩 | `load-dynamic` + 启动自检 + 明确下载指引 |
| 13.5 | 索引过大 | >2000 h 素材内存爆 | 分片索引；`common` 用 `HashSet<u32>` |
| 13.6 | 纯音频假阳性 | 同 BGM / 片头被判包含 | `common_limit` + `min_share` + 画面确认 |
| 13.7 | 菊花链 | A~B、B~C 把 C 并进 A | 代表制 + 拆链（5.5.3） |
| 13.8 | 黑场 / 淡入淡出 | 任意两段黑场都相似 | 黑帧检测 + 静止帧跳过 |
| 13.9 | 长尾容器 | .ts / .rmvb 抽帧失败 | 失败入库，不重试；提示用户 |
| 13.10 | GUI 卡顿 | 万级行列表 | 虚拟化 + 事件限流 |
| 13.11 | eframe API 变化 | 0.38 的 `App::ui` 与旧版不同 | **严格按 8.1 的签名写**；升级前先看 CHANGELOG |

---

## 14. 决策约定（本文没写时怎么办）

1. **优先级**：正确性 > 可解释性 > 性能 > 代码优雅。
2. **参数**：新增可调参数必须进第 9 章表格 + `Config` + 默认值测试。
3. **依赖**：新增 crate 必须写进 2.1 表（版本 + 许可），许可须为 MIT / Apache / BSD / MPL / CC0 之一。
4. **算法改动**：任何会改变「哪些对会匹配」的改动，必须同时 bump `settings_key` 或 `fingerprint_key`。
5. **不确定时**：选**可回退**的方案，在 PR 里写清假设与验证方法，不要静默猜。
6. **与调研报告冲突时**：以本设计文档为准；若本设计文档与源码事实冲突，以源码为准并在 PR 里指出。
7. **不要做的事**：不要为了「跑通」而降低验收标准；不要把失败样本从测试里删掉。

---

## 15. 参考

- 调研报告：[重复视频查找调研报告.md](./重复视频查找调研报告.md)（含 VDF AI 扫描逐行分析，第 9 章）
- VDF 源码：`_research/videoduplicatefinder-master/`
  - `VDF.Core/AI/EmbeddingMath.cs` —— 量化与 Sign-LSH
  - `VDF.Core/AI/OnnxEmbedder.cs` —— DINOv2 预处理与批推理
  - `VDF.Core/ScanEngine_AiPartial.cs` —— 稠密采样与偏移投票
  - `VDF.Core/FFTools/FfmpegEngine.cs:1127` —— `StreamDenseAiFrames`
- VideoCull 源码：`_research/VideoCull-main/electron/`
  - `audio-fingerprint.js` / `sound-search.js` / `partial-clips.js` / `duplicate-utils.js`
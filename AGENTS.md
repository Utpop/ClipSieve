# ClipSieve — Agent 施工指南

> 给自动化 Agent 的开工手册。算法背景、参数依据与 schema 说明都在本文件里：第 7 节
> 是已验证的行为，第 8 节与 8.5 节记录每一条「改回去就会坏」的约束及其实测数字。
> 面向用户的操作说明在 [docs/ClipSieve-使用说明.txt](docs/ClipSieve-使用说明.txt)。

## 1. 项目定位

ClipSieve 用 Rust 找重复视频，重点是**片段包含**：一个一小时的视频与从中截取的
任意时长片段，必须报出「谁是源、谁是片段、片段从源的哪一秒开始、有多长」。

## 2. 环境准备

* Rust 1.92 或以上（workspace 已声明）
* 外部 `ffmpeg` 与 `ffprobe` 6.0 或以上，必须在 PATH
* ONNX Runtime 动态库：只在启用 AI 片段检测时需要

## 3. 构建约束（务必先读）

### 3.1 Windows 路径不能含空格

`rusqlite` 的 bundled SQLite 由 `cc-rs` 调 MSVC 编译。工作目录含空格时 `cl.exe`
报 `D8050: cannot execute ... c1.dll`。本机构建请把 target 放到无空格路径：

```bash
export CARGO_TARGET_DIR='C:/cs-target'
```

注意必须用 **Windows 风格**的写法。MSYS 的 `/c/cs-target` 会被 cargo 当成相对路径，
产物落到一个意料之外的目录。

### 3.2 改源码后必须让它重新编译

cargo 按 mtime 判断是否需要重编。某些写入方式会让 mtime 不前进，导致静默使用旧
二进制，表现为「改了代码但结果没变」。改完源码显式刷新：

```bash
touch crates/<crate>/src/*.rs
```

### 3.3 检查命令

```bash
export CARGO_TARGET_DIR='C:/cs-target'
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

## 4. 工作区结构

```text
crates/
  cs-core/        类型、配置、错误、进度、取消
  cs-media/       ffmpeg/ffprobe 子进程封装、看门狗
  cs-fingerprint/ PDQ、镜像、黑边、chroma 词、帧对齐
  cs-ai/          量化嵌入、Sign-LSH、偏移投票、ONNX 嵌入器
  cs-index/       时长分桶、音频倒排索引
  cs-match/       音频段、burst 画面确认、聚类拆链
  cs-store/       SQLite schema、迁移、版本键、行读写
  cs-pipeline/    编排、事件通道、报告
  cs-cli/         clipsieve 命令行
  cs-gui/         eframe 0.38 桌面应用
```

依赖方向严格单向。**cs-gui 不得直接依赖 cs-media 或 cs-ai**，只能通过 cs-pipeline。

## 5. 数据流

```text
walk → probe → 抽帧 32×32 / 64×64 → PDQ / 镜像 / 黑边
      → 音频 PCM → chroma 词
      → 关键帧 → ONNX 嵌入
            ↓
        cs-store (SQLite)
            ↓
候选生成 → 音频段匹配(按位一致率) → 嵌入偏移投票 → 聚类拆链 → 报告
```

## 6. 命令

```bash
clipsieve probe <files...>            # 打印容器元数据
clipsieve scan <folders...>           # 遍历并入库指纹
clipsieve compare                     # 比对并入库 pairs / groups
clipsieve report [--json] [-o FILE]   # 打印或导出报告
clipsieve init-config [PATH]          # 写默认配置
```

环境变量 `CLIPSIEVE_DATA_DIR` 可覆盖数据目录，测试时用它隔离数据库。

## 7. 已验证的行为

| 能力 | 状态 | 证据 |
|---|---|---|
| 整段重复（重编码） | 可用 | `reencode.mp4` vs `source.mp4`，5/5 样本命中 |
| 镜像（R3） | 可用 | `hflip.mp4` 5/5 命中，走 flip 通道 |
| 黑边裁剪（R2） | 可用 | 双侧对称暗区才算黑边，单侧不算 |
| 音频段匹配 | 可用 | source 与三个派生物共享 1882 词；共享长度均不超过短边时长 |
| 音频多偏移与边扩展 | 可用 | v0.2.9：真实样本 `1 (3).mp4`（26:57）对 `5_6327628098602803857.mp4`（27:03）源文件在 10:41 附近有约 6.3 s 插入，旧结果只有 9 段、覆盖 75%；现在边扩展允许短暂低相似块（weak=threshold-0.12，最多跨 2 块且恢复后提交），refine 后再次 merge 重叠同偏移段，vote_window 核对 posting 词与目标词相等（去掉哈希桶碰撞噪声），v0.3.2 起低于 min_share 但满足 similar_min_share（默认 20% 短边）且不少于 similar_min_secs（默认 15 秒）的已确认对齐音频会保留为 Similar 候选而不是被丢弃，得到 2 段（偏移 -1 词与 +51 词），clip 侧并集覆盖 99.99%、source 侧并集 99.64%，归为整段重复；同一库配对由 3 对增至 6 对：12/81 改判整段重复，新召回 20/42、52/156、64/71 三对 |
| **片段包含（R5，有音轨）** | **可用** | clip30 偏移 90.009 s（真值 90，误差 9 ms），clip90 偏移 100.038 s（真值 100，误差 38 ms）；三次独立扫描结果完全一致 |
| 片段包含（R5，无音轨） | **可用** | `noaudio25.mp4` 偏移 137.5 s（真值 140，误差 2.5 s）；走 AI 嵌入通道 |
| burst 画面确认 | 已接入（仅否决纯 PDQ 配对） | 单进程整段取帧；音频/嵌入判定的配对不受否决 |
| 并发扫描 | 可用 | 按 root 分组、每组独立 worker；结果经有界通道回主线程写库 |
| 扫描中 checkpoint | 可用 | 每 `store.checkpoint_secs` 执行 `wal_checkpoint(PASSIVE)`，崩溃最多丢一个间隔 |
| GUI | 可用 | `clipsieve-gui`：扫描/暂停/续扫/取消、分组列表与缩略图网格、片段双轨时间轴、详情面板、删除二次确认、导出、主题跟随系统 |
| 原子写盘 | 可用 | `cs_core::fsx::write_replacing`：临时文件 + rename；rename 失败先清只读重试，再退回直接写目标。session.json、clipsieve.toml、导出报告共用同一实现；session 写失败保留 dirty 重试 |
| 会话持久化 | 可用 | `<data>/session.json`：目录、页面、视图、排序、筛选、主题、详情栏宽度、运行历史；退出后重开仍在 |
| 配置持久化 | 可用 | 设置页改动即时生效并写回 `clipsieve.toml`（700 ms 防抖 + 退出补写） |
| 缓存失效 | 可用 | 判定看大小 + mtime + `fingerprint_key`；原地重编码（等长改写）也会重算。v0.3.9 起 `fingerprint_key` 规范化忽略 `ai.enabled`（恒写 0 字节以兼容旧 AI-off 行）；AI 数据是否齐全由 `dense_grids`/`dense_frames` 单独判断 |
| 增量删除 | 可用 | 删文件只清涉及它的 pairs / groups，剩一个成员的组一并删除；其余结果保留 |
| 长列表 | 可用 | 分组卡片与片段卡片按实测高度虚拟化，只绘制可见项 |
| 列表行与详情栏排版 | 可用 | v0.1.1：行尾元数据先量宽再截断文件名（`trailing_width` + `caption_width`）、选中底色内缩 4 px、详情栏键值两列 + 预览封顶 132 px、导航栏目录与页条目同列 |
| 控件文字居中 | 可用 | `icons::ink_bounds` 按字形墨迹居中：`labeled_button`、`badge`、缩略图角色胶囊 |
| 缩略图卡片 | 可用 | 整卡画一次底色，缩略图裁进内边距，文字截断在 `text_rect` 内；行尾分数按实测宽度预留 |
| 双轨时间轴 | 可用 | v0.2.9：两排共用一种高亮色；图例写明「蓝色 = 对上的部分 · 空白 = 对不上的部分（两排各按自己的时长画）」，行标签 源文件/片段文件 且行尾标各自总时长；绘制前先 `merge_ranges` 合并相邻区间（避免接缝被看成断档），片段轨道的区间由 `PairView::clip_segments` 优先读取 schema v5 存储的 `clip_ranges` 并夹到 `[0, clip_ms]`（旧行无该列时回退到 `offset..offset+clip_ms` 平移；超出短片长度、不参与覆盖率的区间不再画出来）；刻度右端留 18 px，首末刻度标签 LEFT/RIGHT 对齐 |
| 重复片段分类 | 可用 | v0.2.9：片段页按「完全包含（主视频完整包含片段，可以放心删除）」与「不完全包含（片段有部分内容对不上，需要人工审查）」两类分屏；片段轨道覆盖 = 合并后的片段侧共享区间（schema v5 的 `clip_ranges`，旧行回退到源区间按 `offset_ms` 投影）与 `[0, clip_ms]` 的交集占比；`PairView::is_fully_contained` 要求覆盖率 ≥ 98% 且未对上时长 ≤ 5 秒（两个条件同时成立才可放心删除），否则进人工审查；`LibraryView::clip_counts` 在构建投影时缓存两类计数，`state.clip_tab` 随 session.json 持久化；片上时间轴与覆盖率读取 schema v5 的 `clip_segments`（无该列的旧行回退到按 `offset_ms` 平移）；卡片首行直接写「完全包含 · 可放心删除」或「不完全包含 · 需人工审查」，下方一句给出百分比与未对上秒数 |
| 全窗边距统一 | 可用 | v0.3.7：`theme::PANE_PAD_X = 18` 用于工具栏/状态栏/错误条/详情栏/中央区；卡片两栏用 `(available - item_spacing.x)/2`，不叠加 `add_space` |
| 刷新图标 | 可用 | 300° 圆弧 + 由终点切向算出的箭头两臂（`icons::rotate`） |
| 筛选面板位置 | 可用 | `filter_popup` 由库页面在 `library_toolbar` 下方绘制，工具栏与 `app.rs` 不再有 top 筛选面板；筛选按钮只在页面搜索框旁 |
| 设置重置 | 可用 | 设置页表头「恢复默认值」：`Config::default()` 覆盖全部参数，保留仍存在的组件路径；失效路径丢弃后走 `adopt_downloaded` |
| 无控制台闪烁 | 可用 | `cs-media::proc::hide_console` 统一设 `CREATE_NO_WINDOW`，probe / 缩略图 / 预览不再弹黑框 |
| 组件按需下载 | 可用 | 设置页「外部组件」：FFmpeg / ONNX Runtime / DINOv2 模型一键下载、解压、写配置；Range 续传 + 重试；代理由设置页「网络代理」三选一：不使用代理 / 自动使用系统代理（环境变量优先，其次 Windows 系统代理，ureq `win-system-proxy`+socks）/ 手动地址（http/https/socks5），设置页显示实际选中的代理 |
| 下载代理配置 | 可用 | `[network]`：`proxy_mode = "off" \| "system" \| "manual"`、`proxy_url`；手动地址为空或无效时下载会明确报错，不会静默直连 |
| 排除目录 | 可用 | 「扫描任务」页「添加排除目录」：选中目录及其子目录在遍历前跳过（`WalkOptions.excludes`，`is_same_or_inside` 归一化分隔符并在 Windows 下折叠大小写），随 session.json 持久化；排除根目录本身同样生效 |
| 扫描进度连续性 | 可用 | `Progress.partial`（0..1）由每个 worker 按 probing/画面/音频/嵌入分段上报，经 `ScanMessage::Progress` 聚合所有在跑文件的小数进度；`TaskState.ratio` = (done + partial)/total，不再从 0 直接跳到 1 |
| ETA 显示 | 可用 | `model::format_duration`：<60s 显示秒，<1h 显示 `XmYYs`，≥1h 显示 `XhYYm`（有秒再带 `ZZs`）；任务卡与状态栏共用；所有文件完成后不显示剩余时间 |
| 合并抽帧 | 可用 | 5 个采样时刻的 32×32 与 64×64 灰度帧由一次 ffmpeg 进程（多 `-ss` 输入 + `hstack`/`vstack` filter_complex）产出，每行 128 字节（左 32 宽 + 右 64 宽），像素与逐帧两进程方案逐字节一致；失败回退旧路径 |
| AI 扫描开关与增量补齐 | 可用 | v0.3.9：扫描页/设置页开关直接切换 `ai.enabled`；组件（模型+运行时）未就绪时复选框禁用并提示先下载。`cache_status` 把文件分为 Cached / AiBackfill / Miss：视觉/音频基础指纹有效的已入库文件，若 AI 已启用但 `has_dense_timeline(file)` 为假（dense_grids 与 dense_frames 均无该文件记录）则进入 AI-only 队列；`DriveGroup.backfill` 路径集让 worker 调用 `backfill_dense_file`，仅探测并计算 dense 嵌入（Stage::Embedding），完成后 `put_dense` 只写 dense 时间线，不 upsert 文件行、不重写 visual_samples/audio_words/基础 fingerprint_key。AI 启用时已有 dense 数据的直接 Cached，AI 关闭时保留既有 dense 且不补算；坏文件（DecodeFailed）不反复补齐；取消/失败不提交半截数据、下次重试。旧版启用 AI 扫描的行带 legacy enabled=true 指纹键，`fingerprint_key_legacy_ai_enabled` 识别后原地规范化为 canonical key，避免一次性全量重扫。开关变化仍改变 settings_key，比对前自动清旧配对重算 |
| 推理预处理 | 可用 | ONNX 输入归一化改为每通道 256 项查表（`lut`），去掉每像素两次浮点运算和除法 |
| 整段重复标签 | 可用 | 重复页分组按组内最强关系对显示：完全相同 / 整段重复（重编码）/ 镜像重复 / 裁剪重复；分数标签对非相似关系显示「重复度」，只有 `RelationKind::Similar` 显示「相似度」 |
| 重复/相似页面易读性 | 可用 | v0.3.3/v0.3.5/v0.3.12：重复页卡片显示「可信度」，相似页仍显示琥珀色「相似程度」（`GroupView::degree()` 原始证据分均值）；去掉组号、偏移/共享时钟；白话结论 + 大号百分比 + 10px 圆角条。v0.3.12起折叠只保留标题行（箭头/类型标签/视频数与可释放大小），可信度/相似程度、结论、计算过程按钮、成员和删除按钮全部随展开体隐藏，展开才显示；`state.credibility_open` 的记忆保留，重新展开后仍恢复计算过程。相似组仍无「可释放」「删除全部副本」。 |
| 可信度模型与计算过程 | 可用 | v0.3.5：`PairView::credibility` 给每个副本相对源文件计算 0–100 可信度，保存 `CredibilityItem` 五项：时长一致 15%（较短÷较长）、双侧覆盖 25%（AUDIO/AI 对齐段在两侧分别夹取合并后取较弱侧；纯画面无对齐段不计）、音频证据 25%（位一致率按 `(raw-0.5)/0.5` 从 50% 随机基线归一）、画面证据 20%（visual_score；<80% 为弱印证不计支持通道）、AI 嵌入 15%（命中余弦）。无证据的通道 `strength_pct=None`、贡献 0，有效权重重新归一化；`contribution_pct=weight*strength/active_weight*100`，五项贡献之和等于 `base_pct`。AUDIO、画面≥80%、AI 各算独立支持通道：2 个加 3 分，≥3 个加 5 分；支持 1 个时上限 95%，0 个上限 60%，≥2 上限 100%，最终 `score_pct=clamp(base+bonus,0,ceiling)`。`MemberView.credibility` 在 LibraryView 投影时按成员与源直接配对计算；`GroupView::credibility()` 取非源成员均值，`weakest_credibility()` 低于 85% 在卡片警告；按相似度排序时重复组用可信度、相似组用 degree。v0.3.13：展开重复卡片后可信度数字右侧是纯图标 `Icon::Info` 按钮（悬停提示查看/收起可信度计算过程，无长文字），点击切换 `state.credibility_open`；展开面板用大白话「可信度是怎么算出来的」逐项解释时长一致度、覆盖、声音、画面、AI 证据是否对得上、占重要程度百分比、对基础分贡献约多少；没有数据的项说明不计分也不扣分；说明独立证据加3/5分、单证据封顶95%及最终可信度。模型结构/数值不变。 |
| 相似视频页 | 可用 | v0.3.2：比较阶段会真正产出 `Similar`：画面采样弱一致（≥ `min_matching_samples` 且 < 重复门槛）或音频对齐重叠低于包含门槛但 ≥ `similar_min_share` 且 ≥ `similar_min_secs`，或等长/近等长文件只有部分内容对齐；只列 `kind == Similar` 且组内没有任何整段重复对（`is_duplicate_pair`）或包含对（`SubClip`）的分组；`similar_groups` 在构建投影时缓存；Similar 组 `reclaimable_bytes = 0`、不显示「可释放」与「删除全部副本」，只保留逐文件删除（仍需确认） |
| 比对完成后刷新 | 可用 | `EngineThread::reap_job` 在 join 完成后先 `reload()` 再发 `Idle`；`ScanDone/CompareDone` 只带计数，结果页不再等 F5 才更新；重复的 `ScanDone/CompareDone` 发射已移除，避免历史记录两遍 |
| 音频候选裁剪 | 可用 | `audio_candidates`：采样词查倒排、逐词核对同行位置，只把共享词够多的配对送进窗口投票；`audio.max_pairs` 封顶并 warn |
| 比对设置失效 | 可用 | `run_compare` 读 `meta['settings_key']`，与当前 key 不同则清空 pairs/groups 后重算 |
| 报告区间回填 | 可用 | `build_report` 从 pairs 反推 `shared`，因此“刚比完”和“重启后导出”的 JSON 一致 |
| 取消语义 | 可用 | `MatchError::Cancelled` 在 pipeline 边界映射回 `PipelineError::Cancelled`，取消不再显示为参数错误 |
| 指纹配对 | 可用 | `count_matches` 按时间戳取最近样本配对，网格漂移不再把真副本判成不相关 |
| 阶段进度 | 可用 | 读取指纹、音频匹配、嵌入投票、画面确认、聚类各自上报 Stage；进度事件携带当前文件 |
| 比对阶段进度 | 可用 | v0.3.0：compare_with_progress 在每个阶段报告 (stage, done, total)；画面重复比对/音频段匹配（find_shared_audio_with_progress）/嵌入投票按候选对数，画面确认按配对数，聚类与写入按 1 步；TaskState 的分子分母每阶段重置，加载阶段的 192/192 不再被带到后面，Stage 切换时清空 current |
| 三类审查分级与降误报 | 可用 | v0.3.2：整段重复要求片段侧与源侧覆盖率都 ≥95% 且时长比 ≥95%（音频与 AI 共用 classify_overlap；修复 AI 把 10 分钟子片段当整段的旧 bug）；不满足整段、短片明显更短且有包含证据 → SubClip（GUI 再按覆盖率分完全/不完全）；其余已确认重叠/弱画面一致 → Similar。画面重复需 usable ≥3 且 share ≥ max(min_matching_samples, duplicate_min_matching_samples=0.8)，默认 5 张至少 4 张；3/5 只报 Similar、2/5 不报。dedup 按关系强度合并，弱 Similar 不得抬高已确认重复的证据分或算法标记。可视判定规范化 a<b。相似组不算可回收空间且无批量删除。settings_key 升至 clipsieve-settings-v4（含视觉匹配阈值、similar_min_share、similar_min_secs） |
| 暂停语义 | 可用 | worker 循环开头检查 `PauseToken`，暂停立即生效，不再等有界通道填满 |
| 暂停计时与 ETA | 可用 | v0.3.4：`TaskState::pause()` 记录暂停起点，`elapsed()` 扣除已完成暂停和当前暂停，耗时不再增长；`eta()` 在暂停时返回 None，任务卡标题显示「扫描/比对 已暂停」，状态行显示「已暂停 · 继续后重新估算」而不是跳动倒计时；`resume()` 累计暂停时长，恢复后 ETA 不把暂停时间算进去。AppAction::Pause/Resume 必须调用这两个方法，不能只改 bool |
| 扫描目录树/复选框/列对齐 | 可用 | v0.3.4→v0.3.10：`directory_row` 操作列140px（窄窗按可用宽度收缩）、行高44px、行间垂直间距 `DIRECTORY_ROW_GAP=10px`（取消按钮之间约12px空隙）；左侧22px分支列（有子项用可点箭头，叶子画深灰短横线）、24px槽内21px圆角复选框（未勾选白底 #C8D2E1 1.5px描边，勾选accent底白勾）、20px文件夹图标、可截断路径；路径区域悬停画 `palette.selected` 浅蓝圆角10高亮，止于操作列之前。排除行右侧始终使用 `icons::soft_button`：浅灰蓝 `surface_raised` 圆角高42、图标17、padding(22,9)，`× 取消排除` 文字常规字重 `text_weak`，全部右对齐固定列且与右上蓝色主按钮右边缘一致。根目录默认无常驻删除按钮，`hover_only_action=true`：悬停整行时右侧才显示红色实心「移除」（仍可点击并使用原 SaveSession），静息状态截图只显示树行与空的右侧区域。目录卡标题用24px FolderSolid + 细分隔线（宽=可用宽-操作列-10）；底部依次添加目录/添加排除目录/开始扫描（次按钮，38px高）/开始比对/AI开关/18px `Icon::HelpCircle` 圆形问号提示。复选框/折叠是真实运行时状态：`disabled_roots`/`disabled_excludes`/`collapsed_roots` 与 `enabled_roots()`/`active_excludes()`/`StartScan` 过滤保持一致。测试：静息无红色按钮但soft neutral按钮存在且同右边缘、悬停根行出现红色移除与恰好一条浅蓝行高亮、路径归属/启停/折叠、四个21px真实复选框绘制。 |
| 统一界面风格（v0.3.7） | 可用 | 参考浅色看板风格统一全部页面：`theme::Palette` 新增 `backdrop`（浅蓝灰 #F2F6FC），中央画布与工具栏/状态栏/导航外底用 backdrop，卡片/导航卡用白色 `surface`/`canvas`；`RADIUS=14`、`RADIUS_SMALL=10`、`CARD_PADDING=16`、`NAV_WIDTH=232`；`theme::ACCENT_SOFT=#E4EFFF` 用于页面标题和空状态图标底块；`theme::card_shadow` 为卡片/导航提供柔和阴影。`components::card`、分组卡、片段比较卡统一白底圆角+阴影；`page_header_with` 输出 48px 柔蓝圆角图标块 + PageTitle 28px 标题 + 下方弱化副标题，图标按标题映射 Tasks→Scan/Layers/Copy/Scissors/History/Settings；`labeled_button` 最小高度34px、圆角RADIUS_SMALL、主按钮实心强调色、次按钮浅色底、禁用灰文字；`badge` 为全圆角胶囊；`progress_bar` 高10px。`app` 面板顺序：底部状态栏→左侧全高导航→工具栏（只在右侧内容区上方，backdrop 底）→详情栏→中央 backdrop；`shell::nav` 是内嵌12px边距的白色悬浮圆角卡片：顶部解码缓存品牌图标+ClipSieve，条目为42px圆角胶囊，激活项 `selected` 浅蓝底+accent文字/图标+右侧accent数量徽标，未激活项浅色徽标；Clips与History之间有分隔线，底部显示 `ClipSieve v<pkg version>`（移除旧侧栏扫描目录列表，目录只在扫描任务页展示）。扫描任务页：标题副标题改用「选择要扫描的目录，开始查找重复或相似的视频」；扫描目录卡片头部 FolderSolid+标题，右上角主按钮「开始扫描」，底部保留添加/排除/开始比对/AI开关；运行卡 Pulse+标题与中性圆角暂停/停止；指标条为大号22px数值+小标签+36px竖分隔线（扫描显示总计视频/已扫描/已发现/缓存复用/线程/失败/耗时）；上次扫描/上次比对用 Stats 图标+同一指标条。其他页面复用页头/卡片/按钮自动统一。测试：theme背板/阴影、nav品牌胶囊徽标、所有页面48px标题图标块、任务页目标标签、既有形状测试兼容阴影Shape::Vec嵌套。 |
| 1:1 设计细化（v0.3.8） | 可用 | 在 v0.3.7 基础上贴近参考图：真实粗体字体族 `bold`（`theme::bold_family()` / `bold_font(size)`；`install_fonts` 用 Segoe UI Semibold + Microsoft YaHei Bold 注册，`install_style` 先放默认字体别名，应用初始化顺序改为 install_style→install_fonts）；页面标题、卡片标题、按钮、导航标签/徽标、指标数字使用粗体。`labeled_button` 字号13.8粗体、图标17px：强调按钮 padding(24,10)/最小高40px，次按钮 padding(14,8)/最小高36px。扫描目录卡改为单一目录树（不再分别画根列表/排除标题）：根行可展开折叠嵌套排除项，每行有真实复选框、灰色文件夹、路径、右侧动作；根默认勾选参与扫描、排除项默认勾选生效；红/琥珀动作仍高对比同列。底部新增次按钮「开始扫描」与 AI 旁的圆形提示图标，运行标题「扫描进行中」（暂停仍为「扫描 已暂停」）。主按钮在运行中仍保持蓝色，点击给出“已有任务在运行”提示；所有勾选/折叠都是真实状态，不含装饰性假控件。 |
| 目录卡精修与小字防毛刺（v0.3.10） | 可用 | 按局部参考图重做扫描目录卡：细分隔线、行间0间距、44px行高、右对齐软中性取消按钮、根目录移除改为行悬停显示、选中路径浅蓝高亮、帮助图标改圆形问号。解决粗体小字毛刺：`labeled_button`、`soft_button`、`Icon`/导航标签/计数徽标、可信度标签恢复 `FontId::new(13.5/15/12, FontFamily::Proportional)` 常规字重；真实粗体族仅用于大标题（PageTitle 28、SectionTitle 16整数、品牌22、指标大数字22）且用整数/较大字号。`icons::soft_button` 为中性圆角操作按钮，不随tint变红/琥珀；`Icon::HelpCircle` 画圆圈+问号。测试已更新为中性按钮/悬停移除/右边缘对齐。 |
| 目录按钮行间距（v0.3.11） | 可用 | 44px目录行之间设置 `ui.spacing_mut().item_spacing.y = DIRECTORY_ROW_GAP (10px)`，42px的 soft_button 垂直间隙约12px、40px根目录移除按钮间隙约14px，不再出现2px贴在一起的密集按钮堆。回归测试 `directory_action_buttons_align_right_in_one_column_regardless_of_path_length` 断言相邻取消按钮间隙≥10-2.5px且中心步距=44+10px。 |
| 折叠卡片只留标题行（v0.3.12） | 可用 | `group_card` 在绘制 header 后立即 `if !expanded { return; }`，把可信度/相似程度区、白话结论、弱成员警告、查看可信度计算过程按钮、计算过程、成员列表和操作按钮全部放进展开体；折叠时只显示右侧箭头、类型徽章与「N 个视频 · 可释放…/内容相似…」摘要。即便 `state.credibility_open` 已记录，折叠时不渲染，重新展开恢复。测试 `collapsed_cards_keep_only_the_title_row` 覆盖重复组与相似组折叠后隐藏全部正文和文件名、标题摘要仍在。 |
| 组名与可信度人话解释（v0.3.13） | 可用 | `GroupView::name_key()` 用成员 FileId 升序拼接稳定标识，`default_name()` 返回「组{id}」；`AppState.group_names: HashMap<String,String>` 自定义名持久化在 `Session.group_names`（serde default，sanitize trim+最多32字符），`AppState.group_rename: Option<GroupRename{key,draft,needs_focus}>` 管理内联编辑。group_card 标题行在关系徽章后显示组名（加粗15px）与铅笔 `Icon::Edit` 按钮，点击组名/铅笔进入 TextEdit（回车或失焦保存，Esc取消，空或等于默认名清除覆盖），`commit_group_rename` 统一处理 trim/32字/回退默认；保存后发 AppAction::SaveSession。可信度数字右侧放置仅图标 `Icon::Info` 切换按钮（`icons::button`），悬停文案为查看/收起可信度计算过程，不再绘制长文字按钮；`credibility_process` 改为「可信度是怎么算出来的」大白话逐项说明：时长一致度、双侧覆盖、声音证据（原始位一致率换算）、画面抽样一致度/弱参考、AI相似度、缺失项不计分不扣分、每项重要程度与对基础分贡献、多证据印证加3/5分、单证据95%封顶及最终可信度；不再出现实测与换算/贡献分/加权得分/有效权重合计等术语。测试覆盖默认组名、自定义/trim/32字/空与默认回退、内联编辑文本、Session 往返保存、纯图标（无长文字）、人话解释与折叠隐藏。 |
| 详情栏空状态居中（v0.3.14） | 可用 | `shell::detail` 在 `focused_entry()` 为空时不再 `add_space(24)` 贴顶，而是按可用尺寸 `allocate_ui_with_layout(vec2(avail.x, avail.y), Layout::top_down(Align::Center))`，以 `top = ((available.y - (24图标+6间距+16文字)) * 0.5).max(0)` 垂直居中，同时水平居中绘制 Info 图标与「选中一个文件查看详情」。测试 `empty_detail_sidebar_hint_is_centered_both_ways` 在320×600区域渲染空详情栏，断言文字中心x≈160、图标+文字整体中心y≈300（误差<4px）。 |
| 损坏媒体文件处理（v0.3.15） | 可用 | `scan_file` 对 `extract_fused_samples`、`fingerprint_audio`、`sample_dense` 的 `PipelineError::Media(MediaError)`（排除 `MediaError::Cancelled` 映射为 PipelineError::Cancelled）不再向上抛成扫描级错误，而是 warn 后返回 `failed_row`（FileStatus::DecodeFailed、AudioState::Failed、空指纹），由 run_scan 正常 upsert、计 failed 一次、不发送 FileFailed 原始stderr错误横幅；`fingerprint_key` 照常写入 canonical key，下次扫描由 base_cache_valid 复用失败记录（retry_failed=false 时不重试）。`decode_failure_summary` 只取一条含 [aac/[h264/[hevc/decode failed/Invalid data 的行并截断到220字符用于日志。AI 模型/AI配置等非 Media 错误仍向上报告。测试覆盖摘要长度/单行/保留解码器行及 failed_row 字段。真实损坏样本 V(48)/V(66)/V(67)/这个画质更好但是内容丢失了.mp4 经独立 ffmpeg 验证 AAC/视频损坏，属文件问题非软件问题。 |
| 任务页滚动/指标防折行/缩略图文字溢出（v0.3.16） | 可用 | `tasks` 外层改为 `ScrollArea::vertical().id_salt("tasks-scroll").auto_shrink([false,false]).scroll_bar_visibility(VisibleWhenNeeded)`，原页面主体移入 `tasks_content`，目录多/运行卡/上次扫描/上次比对总高超出窗口时可滚动查看底部卡片。`metric_strip` 用 painter.layout_no_wrap 量出每项 value(22px粗体) 与 label(12px) 的像素宽，按可用宽度整块换行，分隔线仅画在同一行相邻指标之间；`metric` 两行都 `.wrap_mode(TextWrapMode::Extend)`，长耗时如 2h06m05s 不再在数字中间断开，超宽时标签与值一起换行。`file_tile` 用 `fit_text_width` 按真实像素宽度二分截断文件名/元数据并加省略号，替换按26字符预算的旧 ellipsis；文字通过 `painter.with_clip_rect(text_rect)` 裁切到本卡文字条，CJK 长文件名不再伸入相邻卡片。测试：task_page_scrolls_to_reach_bottom_cards（14目录+运行卡+报告，420px高滚轮后露出 Folder10）；long_duration_in_last_scan_metric_stays_on_one_line_and_inside_panel（450px宽下 2h06m05s 单行且不出界、标签同块）；thumbnail_tile_long_chinese_name_is_truncated_and_clipped_inside_its_tile（单行、带省略号、宽度与 clip_rect ≤ TILE_WIDTH-2*TILE_PAD）。 |
| 指标列固定宽度与AI统一切换按钮（v0.3.17） | 可用 | `metric_strip` 不再用随值变化的实际数字宽度：`metric_width_template(label)` 给总计/已扫描/已发现/已缓存/已完成等保留7位数字、新增/复用/文件/配对/分组6位、失败4位、目录5位、线程2位、可释放 `000.00 GiB`、耗时 `00h00m00s`，并用当前粗体字体里最宽的数字字符替换模板数字后测量宽度；`metric_strip` 改为 `painter.galley` 直接绘制，每项在固定槽位内左对齐，值/标签/分隔线坐标只由容量模板和可用宽度决定，数字变化不会推挤分隔符或后续列（整项仍按可用宽度换行）。任务页 AI 选项改用 `icons::toggle_button`：与 `labeled_button` 次按钮同尺寸（高38、圆角RADIUS_SMALL、padding14×9、字号13.5、图标槽17px），以真实方形勾选框 + 对勾代替默认小checkbox；关闭为surface_raised浅底常规文字，开启为palette.selected浅蓝底/accent描边与文字/白勾，禁用保留灰态；点击翻转 `state.cfg.ai.enabled`。去掉原 HelpCircle 问号提示与整条通用帮助图标，保留AI按钮悬停提示。测试 `metric_separators_stay_put_while_numbers_change` 对比68k/0与9999999/1/42/…两次渲染6条分隔线坐标误差<0.1px；`ai_toggle_is_a_unified_button_without_help_icon_and_click_toggles_it` 验证无独立问号图标、38px圆角按钮表面、点击后cfg.ai.enabled=true且稳定帧绘制选中浅蓝底。 |
| 勾选式批量删除与自动标记筛选（v0.3.18） | 可用 | 重复页去掉每组「删除全部副本」及旧一般选择删除按钮/上下文直接删除；`AppState.delete_marks: HashSet<FileId>` 为待删除勾选（不持久化，安全起见），`AppAction::ToggleDeleteMark(id)` 翻转，`absorb_library` 与确认删除后按现存文件清理；Delete 快捷键在重复页只使用 delete_marks，不再使用查看详情的 selection。重复卡片列表行前 `icons::mark_checkbox`（30×44点击区、20px圆角方框、accent底白勾），缩略图 `file_tile` 增加 `marked: Option<bool>` 并在缩略图右上绘制勾选框（返回 (Response, Option<Response>)），点击勾选不改变详情选择/不触发双击打开；`library_toolbar` 在重复页隐藏旧 DeleteSelection。页面上方 `bulk_actions`：按规则批量标记开关、已标记数量与合计大小、唯一点击删除按钮「删除所选（N）」（DANGER强调，打开现有确认框）、清空标记。规则面板 `KeepStrategy::{Balanced,Longest,HighestResolution,LargestSize}`（默认Balanced：分辨率50%+码率30%+时长20%，组内归一化；码率=size*8/duration；平手按综合质量/体积/时长/像素/较小id），`plan_batch_marks` 在可见重复组上每组保留最优一个、其余Source/Copy标记为待删除（不自动标记Clip/Similar），可选 max_duration_mins、max_size_mb 仅约束候选，超限计入 skipped_by_limit 不标记；应用规则替换当前标记，仍可手动增删。`file_row` 元数据行末尾追加文件所在文件夹完整路径（`entry.folder()`，过长由现有Label截断，悬停显示完整）。AI：`AiConfig::default().enabled=true`；任务页与设置页文案统一为「启用 AI 扫描」并去掉括号；GUI `config::load`/`reset_to_defaults` 在组件缺失时把 enabled 置 false，`config::ai_components_ready` 检测路径/安装；`run_scan` 对 enabled但缺ONNX/DINOv2 的配置只跳过AI通道（warn）不让普通音画扫描失败，安装组件后下次扫描自动补 dense。测试：model策略四选一/排除Clip/时长体积限制；GUI无旧删除全部副本按钮、无标记无删除按钮、标记2个显示删除所选（2）与合计、规则面板文案及限制预览、文件行路径显示；AI默认值/重置测试更新。 |
| 删除按钮与普通按钮统一尺寸（v0.3.19） | 可用 | 新增 `icons::danger_button(ui, icon, label, enabled)`：与 `labeled_button` 次按钮完全相同的几何参数（字号13.5、图标17px、padding(14,9)、最小高38px、图标与文字间距8px、圆角RADIUS_SMALL），启用时DANGER红底白字白图标、悬停略深，禁用回退中性灰；不再使用 emphasised=true 的40px/24×10尺寸或 egui 默认按钮。重复页批量「删除所选（N）」改用 danger_button；`components::confirm_dialog` 的「取消」改为同尺寸 `labeled_button(Icon::Close)`，「移到回收站」改为同尺寸 `danger_button(Icon::Trash)`，两者等高。其他已有删除按钮（删除片段、删除N、删除、删除失败等）原本就用非强调 labeled_button或soft_button不高于本规范；之后新增删除按钮必须用danger_button保持与邻居同尺寸。测试 `batch_delete_button_has_the_same_height_as_neighbouring_buttons` 在带标记的重复页渲染并测量「按规则批量标记」「删除所选（1）」「清空标记」表面矩形高度全部=38px（误差<0.1）。 |
| 可信度缺失通道原因区分（v0.3.20） | 可用 | `PairView::credibility_with_stats(duration_a,duration_b,Option<&FingerprintStat>…)` 在投影构建时取两个文件真实指纹计数：若双方 `samples>0` 但 visual_score==0，画面证据写「两份文件都有抽样画面，但这份配对的抽样帧没有达到一致门槛（不计分，也不扣分）」；双方 `dense_frames>0` 但 ai_score None，写「两份文件都已扫描 AI 数据，但这份配对没有达到门槛的 AI 画面命中（不计分，也不扣分）」；音频同理 words>0 但未对齐。若任一方无对应数据则明确「至少一份文件没有可用的…」。旧 `credibility()` 保持无 stats 的通用回退用于单测。`credibility_process` 的 None 分支改为使用 `item.evidence`，不再把“没有命中证据”误写成“没有扫描/AI数据”。数值权重/封顶不变（无命中证据仍不计入权重，不当作0分）。测试 `credibility_explains_scanned_but_unmatched_channels_without_claiming_no_data` 覆盖 stats扫描过但未命中与空stats两种措辞；真实库248/292两文件各有126帧dense、5张visual样本，PDQ最小距离54–64（门槛24），AI最高余弦0.870<0.89，因此仅音频对齐94%计分，95.4→单通道95%封顶。页面fixture stats更新为非零。 |
| 多视角画面指纹与音频/AI画面复核（v0.3.21） | 可用 | `VisualSample` 新增 `phash_rot90`、`phash_rot270`、`phash_square`；`build_samples_with_aspect` 从已解码的 32×32 灰度帧计算旋转90/270 PDQ，并按源宽高比从拉伸帧映射出居中正方形区域再算 PDQ；旧 `build_samples` 保持兼容（正方形缺省 None）。schema v6 为 `visual_samples` 增加三列，旧行读回 None；`needs_visual_backfill` 检测有样本但缺旋转视角的行，`run_scan` 将其纳入 `VisualBackfill` 轻量路径：只探测+重抽5个采样帧并写回画面样本，不改文件行/音频/稠密数据，不触发全量重算。`count_matches` 新增 `rotated`（对 A/B 四个相对旋转方向分别计数后取最大，要求同一方向跨样本一致）与 `square`；`cropped` 现在支持只有一侧有黑边裁剪哈希时与另一侧普通哈希比较，镜像也做双向；`share()` 取 normal/flipped/cropped/rotated/square 最大值。`confirm_pairs` 现在对 AUDIO/AI 配对也执行 burst 复核：通过时把实测均值写入 `visual_score` 并加 PDQ 标记（可信度获得画面通道）；强音频/AI 配对即使画面未通过也保留；仅 `Similar` 且无画面佐证的弱配对丢弃；`verify.rs` 的 burst 哈希集合加入旋转视角。`settings_key` 升至 `clipsieve-settings-v5`（下次比对自动清旧配对）。测试：`geometric_views_are_built_and_rotated_copy_matches`、`centered_square_view_requires_the_source_aspect`、`visual_samples_round_trip`含新列与`needs_visual_backfill=false`；临时CLI真实ffmpeg smoke：首次扫描5样本三新列全非空，清空新列后再次扫描只走VisualBackfill并恢复（1文件0.4s vs首次2.0s）。 |
| 稠密帧真实时间戳（v0.3.22） | 可用 | schema v7 给 `dense_frames` 增加 `ts_ms`；`MediaTools::keyframe_timestamps` 用 ffprobe 读视频包 flags/pts（不解码、不推理）列出关键帧真实时间；`map_grid_to_keyframes` 把每个名义稠密槽映射到最近的已解码关键帧时间（平手取较早）。`put_dense_timed`/`get_dense_with_times` 读写每槽时间，旧 `put_dense`/`get_dense` 保持合成网格兼容；`get_dense_with_times` 对旧 NULL 行回退 `idx*interval`。`sample_dense`/`backfill_dense_file` 返回 `dense_timestamps`；新增 `needs_dense_timestamp_backfill` 与 `DenseTimestampBackfill` 轻量路径，`run_scan` 只读关键帧包列表并 `update_dense_timestamps`，不重算 AI 嵌入、不改音频/画面。`match_timeline_parts_timed` 使用显式时间戳计算偏移/覆盖，`CompareInput.dense_timestamps` 由加载阶段填入；旧调用回退名义网格。测试：`timed_vote_uses_real_presentation_timestamps` 验证 47.3s 非网格偏移不被量化；`dense_slots_map_to_nearest_keyframe_with_earlier_tie_break`；`dense_timestamps_round_trip_and_detect_missing_metadata`。 |
| AI 全库倒排索引候选生成（v0.3.23） | 可用 | `ai_pairs` 不再用 `containment_pairs` 做短×长全配对；`ai_candidate_pairs` 对所有含稠密时间线的文件建立 Sign-LSH 12×32位分段倒排索引，逐片段帧查询各段，只把命中其他文件的不同帧计数，按不同片段帧命中数降序、确定性截断到 `ai.max_pairs`；候选再走原有 `match_timeline_parts_timed` 精确余弦/偏移/覆盖投票，召回判定不变。测试 `inverted_ai_index_finds_matching_clip_and_ignores_unrelated` 验证同内容片段/源文件成为候选、无关随机符号向量不进入候选。`settings_key` 已因v0.3.21升v5；本次候选生成变化随下次比对生效。 |
| 稠密 PDQ 序列与多重索引视觉片段通道（v0.3.24） | 可用 | schema v8 新增 `dense_visual`（frame_idx, ts_ms, phash, phash_rot90, phash_rot270, quality）。`dense_visual_from_rgb224` 将已解码的224RGB按7×7面积平均降到32灰并计算三视角PDQ。`sample_dense` 在AI关键帧回调里顺带算PDQ（几乎不增解码）；AI关闭时 `scan_file` 走 `sample_dense_visual_only` 只解关键帧算PDQ；`backfill_dense_visual_file` 为旧行/缺表文件走轻量补算，不跑ONNX。`put_dense_visual/get_dense_visual/has_dense_visual` 存取；`run_scan` 在视觉/时间戳回填后若缺 dense_visual 调度 `DenseVisualBackfill`。比对新增 `dense_visual_pairs`：对每帧三视角做8×32位PDQ分段多重索引、不同片段帧命中≥min_consistent_hits成为候选（每对取最佳视角），再按真实时间戳做PDQ距离≤24的偏移投票、中位数偏移、容差与连续覆盖门槛，产出 PDQ-only PairMatch（含clip_segments/segments，供可信度获得画面通道），然后与音频/AI dedup合并。`settings_key` 升 `clipsieve-settings-v6`。测试 `dense_visual_sequence_votes_a_silent_clip_without_audio_or_ai` 验证无音轨无AI片段得到 offset=30000、visual_score=1、SubClip。P2 SSCD/白化经评估不采用：需新模型下载/全库重标定，CPU推理成本远高于现方案，保留DINOv2作为可选重路线记录。 |
| 排除目录生效与持久化（v0.3.25） | 可用 | 修复「排除目录失效」：`run_scan` 在遍历前把数据库内位于排除目录（含子目录，`is_same_or_inside` 大小写/分隔符归一）的文件记录删除（仅删索引记录与相关 pairs/groups，不动磁盘文件），因此被排除目录已有文件不再出现在计数/比对结果；新排除目录首次扫描即从库中移除。GUI `poll_picker` 判断排除目录是否位于扫描根内改用 `cs_pipeline::is_same_or_inside`（修复 Windows 大小写/尾斜杠导致被误拒）；`pages` 切换排除勾选后发 `SaveSession`；`Session` 新增 `disabled_excludes`（serde default）保存取消勾选的排除项，重启后仍保持未启用。 |
| 扫描中修改排除立即停止旧任务（v0.3.26） | 可用 | `AppAction::StartScan` 在启动时对 `active_excludes()` 做快照，运行中的任务不会感知之后勾选/移除的排除项。修复：`pages` 在扫描运行中切换排除勾选或移除排除项时改发 `AppAction::Stop`（`Stop` 同时 `session_writer.mark_dirty()` 保存会话）；「添加排除目录」按钮在 busy 时禁用，避免运行中新增排除却无提示。用户需在修改排除后重新点「开始扫描」，此时 `run_scan` 会先清理排除目录内旧索引再按新排除遍历。 |
| 大文件时间戳回填超时修复（v0.3.27） | 可用 | `MediaTools::keyframe_timestamps` 的 ffprobe 包扫描 watchdog 由 `window(1s)` 的 60 秒最小值改为 `window(60s)`（约 `60*5+10=310s`，clamp 到 `watchdog_max_secs=360s`）。实测 1.26GB 4K30、658秒文件单独包扫描7.16秒、稠密PDQ解码6.8秒；多 worker 并发回填大量大文件时60秒最小值可能被I/O争用触发误超时（报错 external process timed out after 60 s）。回填本身只读关键帧包列表，不重算嵌入。 |
| 稠密视觉回填复用已有时间戳（v0.3.28） | 可用 | 修复大文件稠密PDQ回填再次触发 ffprobe `external process timed out after 310 s`：`backfill_dense_visual_file` 接收 `existing_timestamps`，`run_scan` 通过新 `get_dense_timestamps` 只读 `dense_frames.ts_ms` 并随 `DriveGroup.dense_visual_backfill: HashMap<PathBuf, Vec<u64>>` 传给 worker；`sample_dense_visual_only` 若已有足够时间戳直接复用，不再重复 ffprobe 包扫描。仅当 AI 关闭且没有 dense 时间线的旧文件才回退 `keyframe_timestamps`，其 watchdog 提升至最大360秒。 |
| 关键帧时间改用流式关键帧解码 + 去掉暂停提示（v0.3.29） | 可用 | `MediaTools::keyframe_timestamps` 不再用 ffprobe 全包扫描（`-show_packets` 在个别4.8GB+文件上并发可超过310/360秒触发 total-timeout）。改为 `ffmpeg -skip_frame nokey -vf scale=32:32,format=gray,showinfo -f rawvideo pipe:1`，通过 `proc::run_streaming_capture` 边解码关键帧边收集 stderr 的 `Parsed_showinfo pts_time`；watchdog 为「无输出」360秒而非总时长，每解出一帧即重置，慢盘大文件不会误超时。只需解码关键帧缩到32灰，不跑ONNX。单测4.8GB/4.9GB文件关键帧解码约50秒、首帧约0.9秒。GUI任务卡删除暂停时红框提示「已暂停 · 继续后重新估算」，暂停标题仍显示在任务名「计算嵌入 已暂停」，暂停时隐藏倒计时；测试改为断言该提示不存在。 |
| 比对画面复核不因单对文件不可读而中止（v0.3.30） | 可用 | `verify_pair` 的 `extract_burst` 遇到非取消除 `MediaError`（例如 Windows 路径含丢失原字符后的 `U+FFFD`，ffmpeg 报 `Some(-42)` / `Illegal byte sequence`，或文件已缺失/损坏）时记录 debug 并返回 `VisualVerdict::undecided()`；`confirm_pairs` 按既有 `verdict.checks == 0` 分支保留原始 AUDIO/AI 证据与分数、不添加 PDQ 标记，其他配对继续复核并正常入库，GUI 不再弹出 `media error` 错误条。`MediaError::Cancelled` 仍映射为 `MatchError::Cancelled`，取消语义不变。测试：`an_unreadable_burst_keeps_confirmation_undecided`、`cancellation_is_not_swallowed_as_an_unreadable_burst`、`unreadable_bursts_do_not_abort_comparison`（真实 ffmpeg 以 -42 退出时 compare 仍返回原音频配对）。 |
| 重新扫描清理已不存在的旧路径（v0.3.31） | 可用 | 修复文件在 ClipSieve 外被移走/扁平化后，旧数据库行仍显示为“重复副本”并制造幽灵路径：`run_scan` 在 walk 完成后仅对无遍历错误的扫描根调用 `forget_missing_files`，只清理位于这些根下且 `std::fs::metadata` 明确返回 `ErrorKind::NotFound` 的存储行（权限错误、离线盘、遍历不完整一律不删）；复用 `forget_stored_files` 事务，外键级联清理指纹，只删除涉及失联行的 pairs，groups 少到不足 2 个成员才删除，无关扫描根和无关结果不变。测试：`missing_rows_are_forgotten_with_their_results_only_in_completed_roots`、`scanning_a_healthy_root_forgets_files_that_moved_away`、`scanning_an_unavailable_root_preserves_stored_files`。真实库副本核查：`D:\Videos\tutuya01` 磁盘 192 个文件但旧库有 199 行，其中 7 行属于已不存在的旧子目录，5 对结果和 4 个组引用了失联行。 |
| 工具栏内容 | 可用 | 工具栏只放别处没有的：运行状态/文件计数、数据目录（点击打开）、快捷键表、刷新/导出/设置 |
| 文字不可选中 | 可用 | `style.interaction.selectable_labels = false`；否则从文件名开始的拖动只会选中标签而不是整行 |
| 停止按钮 | 可用 | 扫描/比对跑在独立线程（`spawn_job`），命令循环始终在 `recv_timeout`，`Cancel`/`SetPaused` 立即生效；停止走 `ScanCancelled`/`CompareCancelled` 提示而非错误条 |
| 启动提升权限 | 可用 | `cs-elevate` 用 runas 重启自身（`CS_ELEVATE_CHECK=1` 可静默自检）；不放 manifest 是因为 manifest 覆盖全部 target，测试二进制会被 UAC 挡住（os error 740）|
| CJK 标签字号 | 可用 | v0.3.7：导航 15 px、按钮 13.5 px；13 px 下无 hinting 的雅黑会把「历」内部细笔画并进相邻像素 |
| 应用图标 | 可用 | v0.3.1：`crates/cs-gui/assets/clipsieve-source.png`（透明 PNG）经 `scripts/make_icon.py` 裁掉透明边并居中，生成 512×512 `clipsieve.png` 与 16/20/24/32/40/48/64/128/256 多尺寸 `clipsieve.ico`；`build.rs`（winresource）嵌入 exe 资源，`main.rs` 用 PNG 设置窗口/任务栏/Alt+Tab 图标 |
| 发布包 | 可用 | `scripts/package.sh` → `EXE/ClipSieve-<version>.zip`（单个 exe + 使用说明，不内置 ffmpeg/模型）；7z 显式带 `-mcu=on` 写入 UTF-8 文件名，避免新版 7-Zip 在 Windows 上把中文说明文件名写成乱码 |

## 8. 二十个必踩的坑（都已修，别改回去）

1. **PDQ 质量分必须是标准差，不是梯度。**
   32×32 是面积加权降采样，邻域差极小，梯度度量会把所有真实帧判为低质（<50），
   整条视觉通道静默停摆。标准差在 32 处饱和即可区分平坦帧与有内容的帧。

2. **音频相似度必须按位算，不能整词相等。**
   chroma 词是 32 个频带比较。重编码会让分析网格漂移不到一个 hop，翻转少数几个
   比较位，但底下的音频没变。实测：30 s 片段整词一致率 0.52、按位 0.97；90 s 片段
   整词 0.15、按位 0.92。用整词相等做阈值会把真副本判成不相似。

3. **常见词过滤要有两个闸门。**
   比例闸门随库规模缩放，绝对闸门是下限。一个满是副本的目录里，共享音频本就出现
   在多数文件中；只看比例会把证明重复的那些词全丢掉。

4. **聚类必须按成员表查找，不能只查代表。**
   否则每一端的文件只要不是代表，就会另开一个组，同一个簇被拆成 N 个重叠组。
   同时组类型要落库（schema v2 的 `groups.kind`），不能读时重推。成员顺序另需
   `groups.seq` 列（schema v3），否则按角色字母序读回时 clip 会排在 source 前面。

5. **偏移必须用「源起点 − 片段起点」。**
   两条时间轴原点不同，源位置本身不是偏移。用源位置上报，会让「第 90 秒切出的
   片段」报成 94 秒。实测改正后误差从 4.1 s 降到 0.009 s。

6. **边界必须按块回填，且有上界。**
   窗口网格是 5 s 一个步长，第一个过阈值的窗口可能整整晚一步，直接吃掉全部偏移
   预算。回填的两个前提：正向回填上界取「短片的词数」，重叠段互斥去重。
   两个方向都要搜，取块一致率更高的一方，**不是取更长的一方**。

7. **不要依赖 HashMap 迭代顺序。**
   投票选最大桶时若平票，`max_by_key` 会随哈希顺序给出不同结果，表现为同一份输入
   两次运行偏移差二十秒。平票必须显式按桶号决胜负。

8. **白化窗口必须居中，不能是滑动平均。**
   因果滑动平均带着此前全部帧的状态，片段与源在同一时刻看到不同的均值。实测 30 s
   片段前 4 s 与源的块一致率只有 0.64，8 s 后才到 0.92，整段开头不可用。改成居中的
   ±16 帧后，同一段音频在不同前置上下文下词一致率为 1.000。代价是词不能在 `push()`
   里产出，`finish()` 才统一计算。

9. **边界行走两条时间轴各用各的游标。**
   `refine_edges` 前向游标曾用 a 轴坐标当作 b 轴位置，90 s 片段（724 词）在第一个块
   就越界退出，只报出窗口投票找到的 561 词。另外块大小必须允许最后一步缩短，否则两端
   各丢最多 15 词。

10. **扫描进度必须带文件内小数进度，不能只报完成文件数。**
    只按文件计数时，一个大文件要解码几分钟，期间进度停在 `0/N` 然后直接到 `N/N`。
    现在 `Progress.partial` 由 worker 按阶段（0.05 探测、0.15 画面、0.55 音频、AI 到 1.0）
    上报，`ScanMessage::Progress` 在主线程汇总所有在跑文件的小数；`TaskState.ratio`
    必须加上 `partial`，`eta` 的样本门槛也是 `done + partial >= 1`。把 `partial` 改回
    0 或只在完成后更新，会恢复「0/100 卡住然后跳 100」。

11. **合并抽帧的像素布局不能改。**
    一次 ffmpeg 进程为每个采样时刻生成两帧：`hstack` 的 32×32 在左（行宽 128 的前
    32 字节）、64×64 在右（第 64..128 字节），`vstack` 后每块 8192 字节。改 filter 或
    stride 会让 32 与 64 的取块错位，PDQ 与黑边检测同时静默失效。失败时必须回退到
    `extract_samples_separately`。

12. **相似页与重复页必须由关系的实际构成决定，不能只看组的单一 kind。**
    聚类器只把一种主导 kind 写进 `groups`，一个组可以同时有整段副本和片段；以前
    相似页过 `kind` 过滤时整段重复组漏进来。现在 `compute_duplicate_groups` 与
    `compute_similar_groups` 在投影构建时各算一份缓存：重复页 = 组内有任何
    `is_duplicate_pair` 对，相似页 = 组内没有任何整段重复对、没有任何 `SubClip` 对且
    kind 为 `Similar`。分组标签 `display_kind` 按组内最强的整段重复对显示，分数标签
    只有 `Similar` 用「相似度」，其余用「重复度」。只按单一 kind 过滤会再次出现
    「重复组标相似」「相似页混入完全相同文件」。

13. **比对/扫描完成后必须重新载入库。**
    `ScanDone/CompareDone` 只带计数，结果在数据库里；`EngineThread::reap_job` join 完
    必须 `reload()` 再发 `Idle`，否则结果页要等用户按 F5 才更新。另外 `start_scan`/
    `start_compare` 里不能再单独发 `ScanDone/CompareDone`，`run_with_events` 已经转发
    过一次，重复发送会让历史记录每条跑两遍。

14. **片段两侧时间轴必须分别保存，不能只存源侧区间再用一个 `offset_ms` 平移。**
    源文件或片段一方有插入/删减时，同一对文件会以多个偏移对齐（实测 12/81：前 10:41 偏移 -1 词，之后偏移 +51 词，即 6.3 s 插入）。旧 `PairMatch.segments` 只存源侧毫秒区间 + 最长段算出的单一 offset，GUI 和 v0.2.8 覆盖率都按这个 offset 投影，导致片段轨道错位、显示 75% 覆盖而误判为不完全包含（实际源文件包含整个片段）。schema v5 给 `pairs` 加 `clip_segments BLOB`（JSON `Vec<TimeRange>`），compare 的音频/视觉/AI 三条路径都要写；读取旧 NULL 时回退到 offset 平移。改这里必须 bump schema 版本，旧库自动迁移。

15. **音频边扩展必须在低相似块后“恢复才提交”，并把 refine 后的重叠段再合并。**
    `refine_edges` 原先遇到第一个低于 `edge_similarity` 的 16 词块就停；重编码音频在相同内容上常掉到 0.7–0.8（无关音频约 0.5），旧阈值把真实重复切碎成多段（样例只召回 9 段）。现在允许 2 个低于 weak=threshold-0.12 的块作为暂挂，后续块达到 weak 才提交（否则回滚）；refine 后再 `merge_segments` 一次，避免同偏移重叠段在 `shared_words` 里重复计数。改这条会改变召回边界；v0.3.2 已把 `settings_key` 升到 clipsieve-settings-v4，连同视觉匹配阈值与 Similar 下限一起纳入。

16. **整段重复必须同时看两侧覆盖率，不能只看一边。**
    AI 通道曾用 shared / shorter.duration ≥ 0.95 判 SameContent：一个 10 分钟片段在 1 小时源里覆盖自身 100%，却只有源时长的 1/6，结果被标成整段重复、从片段页消失。音频通道虽然看了源侧 95%，但同长度两个视频只重叠 60% 时仍会被叫整段重复。现在音频/AI 共用 `classify_overlap`：片侧覆盖 ≥95%、源侧覆盖 ≥95%、时长比 ≥95% 才是 SameContent；短片明显更短且含包含证据才是 SubClip。GUI 片段页的完全/不完全包含仍是 98% + ≤5 秒的第二层更严标准。

17. **弱相似不是重复：相似档必须有下限且不能被当成可删除。**
    `RelationKind::Similar` 以前没有任何生产者，相似页永远为空；若简单把 3/5 画面一致或任意共享音频都算重复，会制造大量假重复。现在画面 3/5 只进 Similar（≥4/5 才可能是重复），音频低于 min_share 但 ≥similar_min_share 且 ≥similar_min_secs 才进 Similar；2/5 或只是一小段 10 秒窗不报。dedup 不能让 Similar 覆盖 SameContent/SubClip 或把分数/算法标记并入已确认重复。Similar 组不是副本：`reclaimable_bytes=0`，报告/界面不计可释放，界面不提供「删除全部副本」。把 Similar 的最低阈值降到 0.5、去掉 15 秒绝对下限或让弱证据覆盖强关系，都会重新引入误报。

18. **可信度不是改个标签，也不能把不可用通道算 0 分。**
    旧的「重复程度」只是各通道原始相似分的均值，没有纳入时长一致和双侧覆盖，也不是重复概率。现在 `Credibility` 必须保留五项依据：时长 15% + 覆盖 25% + 音频 25% + 画面 20% + AI 15%；音频原始位一致率要按 50% 随机基线归一；缺失/无证据的通道 `strength_pct=None`、贡献 0 并重新归一化有效权重，不能当 0 分拉低；贡献分之和必须等于加权得分。支持通道只数 AUDIO、画面≥80%、AI：2 个 +3、3 个 +5；单通道最高 95%，防止只有音频时虚报 100%。每组可展开计算过程，改权重/阈值时必须同步更新分母、贡献分、加成、封顶与测试；Similar 页继续用 degree，不能把相似当成重复概率。

19. **页面背景和卡片不能用同一个颜色，侧栏保持全高悬浮卡片。**
    v0.3.7 起浅色主题 `backdrop`(#F2F6FC) 只用于中央页底/工具栏/状态栏/导航外侧，卡片必须填白色 `canvas`/`surface`，否则白卡与浅蓝背景的层次消失、又变回旧版一整片纯白。`Frame::shadow` 后卡片边框/阴影会作为嵌套 `Shape::Vec` 发出，无头测试检查卡片矩形要递归进 Vec；只看顶层会误把标签页的小边框当成卡片。导航条不要加回顶部工具栏或旧左侧目录列表；品牌纹理通过 `ctx.data` 缓存，测试必须清空 `textures_delta`。目录卡视觉按v0.3.10参考：排除项用浅灰蓝实心/描边大字按钮（不是贴边小灰×），所有取消按钮右对齐同列且与主按钮右边缘一致；根目录移除按钮只在行悬停显示（红色实心），静息无移除按钮。小字号按钮/导航/徽标/普通标签必须用常规字重，仅≥16px标题或22px大数字用真实粗体，否则雅黑粗体在egui灰度atlas里会出现毛刺。改主题令牌要同时检查深色主题、可读字号下限（按钮13.8、导航15、标题28）和上述样式回归测试。粗体必须走 `bold_font`，测试仅有 install_style 的默认字体别名；真实应用必须最后 install_fonts 覆盖。目录树复选框不是装饰：根取消勾选必须不进入 StartScan roots，排除取消勾选必须不进入 excludes，折叠只影响显示不能删除排除规则；不要把 disabled/collapsed 状态写丢成只画图标的死控件。

20. **AI 开关不能继续放在基础指纹键里，否则要么全库重扫、要么关掉 AI 就丢缓存。**
    v0.3.9：`fingerprint_key` 的 AI 参数哈希固定写 disabled 字节（与旧 AI-off 键逐字节一致），`ai.enabled` 只影响 settings_key。是否已有 AI 数据绝不能看 fingerprint_key，而要看 `cs_store::has_dense_timeline(file_id)`（dense_grids 或 dense_frames 存在即算完整；put_dense 事务原子写入）。`run_scan` 必须用 `cache_status` 三分：Miss=全量扫描；Cached=跳过；AiBackfill=只进 `DriveGroup.backfill`，由 `backfill_dense_file` 计算 dense 后仅 `put_dense`，绝不能用全量 scan_file 覆盖已有效的 visual_samples/audio_words 或把已扫描计数算错。旧 AI-on 行用 `fingerprint_key_legacy_ai_enabled` 兼容并规范化；若删掉该兼容会让旧 AI-on 库突然全量重扫。坏文件、取消/失败不能当作已补齐；变更 AI 采样参数仍会改变基础键触发全量重扫，这是刻意的（嵌入网格/维度必须匹配）。

## 8.5 AI 通道的四个必知约束

1. **ONNX Runtime 一个进程只能有一个 Environment。**
   每个 worker 线程各自加载模型时，从第二个线程起报「only one environment is
   allowed per process」。会话必须放在进程级 `OnceLock<Mutex<...>>` 里
   （见 `cs-ai/src/shared.rs`），用 `with_embedder` 借出。

2. **采样间隔必须落库，不能读时重推。**
   扫描时用 `grid_intervals(时长)` 得到间隔，读回时若重算，四舍五入落点不同就会
   把两个文件放到不同网格上，所有偏移静默错位。schema v4 的 `dense_grids` 记录它。

3. **一致性命中必须再加三道约束，否则误报爆炸：**
   - **覆盖率**：命中要连续覆盖片段一定比例（`min_covered_share`，默认 0.5）。
     只靠「命中数 ≥ 法定人数」时，散落各处的偶然命中会拼出比片段还长的共享段
     （实测 25 s 片段报成 85 s）。
   - **每片段帧只留一个命中**：关键帧采样让相邻槽位落到同一源帧，一帧多投会把
     某个簇抬高，把正确偏移挤掉（实测 140 s 的片段被报成 105 s）。
   - **容差按网格收紧**：固定 30 s 容差横跨 6 个 5 s 槽，两个真实对齐点会被粘成
     一簇。现在取 `min(配置值, 2 × 帧间隔)`。

4. **偏移用中位数，不用众数。**
   众数在大容差下会选到簇交界处，实测比中位数差 75 s。

## 9. 测试语料怎么造

`scripts/gen_corpus.sh` 生成 8 个文件：source、reencode、crop、hflip、clip30、
clip90、noaudio25、unrelated。

音频用 **brown 噪声**，不要用合成正弦或琶音。实测三次 AAC 编码后的 chroma 一致率：

| 音源 | 一致率 |
|---|---|
| brown 噪声 | 0.98 |
| pink 噪声 | 0.92 |
| 和弦 | 0.41 |
| 扫频 | 0.45 |
| 琶音 | 0.12 |

合成音的相位跳变会被编码器摧毁，用它验证音频路径只会得到假阴性。

验收测试：`cargo test -p cs-pipeline --test acceptance -- --ignored`，断言偏移
误差 ≤ 5 s、共享长度 ≥ 片段一半、无关文件不进结果。

## 10. 下一步

1. 断点续扫：目前取消后重扫会复用已完成的行，但没有"上次停在第几个文件"的记录
2. 播放器联动（片段对比页现在只画共享区间，不内嵌解码播放）

## 11. 提交纪律

* **每轮改动结束都要 `git commit` + `git push`（用户已明确要求，长期有效）。**
  每条消息一个提交，提交信息写清：改了什么、怎么验证的、是否偏离了本文件第 7～8 节的约束。
* 推送前必须先过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace`；有失败就不提交。
* 版本号随每次发布递增 0.1（`Cargo.toml` 的 `workspace.package.version` 与
  `scripts/package.sh` 的默认版本一起改）。
* 改算法语义必须同时 bump `settings_key` 或 `fingerprint_key`
* 实现与本文件冲突时，改实现的同时**同步修正本文件**：第 7 节的行为表和第 8 节的
  约束必须与代码一致，否则下一个 Agent 会照着错的说明改。
* `EXE/` 是发布产物，已加入 `.gitignore`，不进仓库

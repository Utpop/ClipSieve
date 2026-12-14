# ClipSieve

找重复视频，重点在**片段包含**：一个一小时的视频，与从中截走的任意时长片段，要报出
谁是源、谁是片段、片段从源的第几秒开始、有多长。

比较的三种方式并行使用，都不看文件名或大小：

- **画面指纹（PDQ）**：32×32 灰度帧算 256 位感知哈希，容忍重编码；镜像与黑边裁剪各有独立通道
- **音频指纹（chroma）**：11 kHz 单声道，32 个频带的比较位组成词，按**位**比较而不是整词相等
- **关键帧嵌入（DINOv2）**：每 5 s 一帧的 384 维量化向量，偏移投票找出「包含」关系，没音轨也能用

结果落进 SQLite，GUI 与命令行共享同一份数据。

## 下载与运行

发布包在 [EXE/](EXE) 之外的 release 页：一个 `ClipSieve.exe` 加一份使用说明，不内置
ffmpeg、ONNX Runtime 和模型。第一次启动后在「设置 → 外部组件」依次点三下，程序会自己
下载、解压、写配置。已经装了 ffmpeg 6.0+ 的机器会自动从 PATH 找到它。

> Windows 上启动会弹一次 UAC。数据目录在 `%LOCALAPPDATA%\ClipSieve`，窗口每次改动都要
> 原子替换 `session.json` 与数据库；不提权时这一步会被扫描器或备份工具挡住，报
> `Access is denied (os error 5)`，表现是「改了页面，重启后没记住」。拒绝提权程序照常
> 运行，只是保存可能失败。

## 命令

```bash
clipsieve probe <files...>            # 打印容器元数据
clipsieve scan <folders...>           # 遍历并入库指纹
clipsieve compare                     # 比对并入库 pairs / groups
clipsieve report [--json] [-o FILE]   # 打印或导出报告
clipsieve init-config [PATH]          # 写默认配置
```

`CLIPSIEVE_DATA_DIR` 覆盖数据目录，测试时用它隔离数据库。

## 从源码构建

需要 Rust 1.92 或以上，以及 MSVC 工具链（`rusqlite` 的 bundled SQLite 由 cc-rs 编译）。

```bash
# 工作目录不能含空格：cl.exe 会报 D8050
export CARGO_TARGET_DIR='C:/cs-target'

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

发布包：

```bash
bash scripts/package.sh 0.2.3
# EXE/ClipSieve-0.2.3/ 与 EXE/ClipSieve-0.2.3.zip
```

## 工作区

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
  cs-elevate/     启动时自我提权（Windows）
```

依赖方向严格单向：`cs-gui` 不直接依赖 `cs-media` 或 `cs-ai`，只经 `cs-pipeline`。

## 数据流

```text
walk → probe → 抽帧 32×32 / 64×64 → PDQ / 镜像 / 黑边
      → 音频 PCM → chroma 词
      → 关键帧 → ONNX 嵌入
            ↓
        cs-store (SQLite)
            ↓
候选生成 → 音频段匹配(按位一致率) → 嵌入偏移投票 → 聚类拆链 → 报告
```

## 实测

| 能力 | 结果 |
|---|---|
| 整段重复（重编码） | 5/5 样本命中 |
| 镜像 | 5/5 命中，走 flip 通道 |
| 黑边裁剪 | 双侧对称暗区才算，单侧不算 |
| 片段包含（有音轨） | 30 s 片段偏移误差 9 ms，90 s 片段误差 38 ms；三次独立扫描一致 |
| 片段包含（无音轨） | 25 s 片段偏移误差 2.5 s，走嵌入通道 |

## 文档

- [docs/ClipSieve-代码设计.md](docs/ClipSieve-代码设计.md) — 算法、参数表、schema、每个决策的实测依据
- [docs/重复视频查找调研报告.md](docs/重复视频查找调研报告.md) — 上游方案调研
- [AGENTS.md](AGENTS.md) — 施工指南：构建约束、已验证行为、必踩的坑、提交纪律

## 许可

MIT OR Apache-2.0。

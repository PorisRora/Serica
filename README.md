<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/header-dark.svg">
    <img src="docs/brand/header-light.svg" width="100%" alt="Serica 轻绡">
  </picture>
</p>
<div align="center">
  <p><strong>独立 Rust 实现的 E-mote（PSB v2–v4）骨骼物理、双三次曲面与双后端渲染库</strong></p>
  <p>
    <a href="https://github.com/PorisRora/Serica/actions/workflows/ci.yml"><img src="https://github.com/PorisRora/Serica/actions/workflows/ci.yml/badge.svg?branch=main" alt="GitHub Actions 持续集成"></a>
    <a href="https://github.com/PorisRora/Serica/releases/tag/v1.0.0"><img src="https://img.shields.io/badge/release-v1.0.0-357990" alt="Serica v1.0.0"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-66768f" alt="GPL-3.0-or-later"></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-b46d48?logo=rust&amp;logoColor=white" alt="Rust"></a>
    <img src="https://img.shields.io/badge/PSB-v2%E2%80%93v4-357990" alt="PSB v2–v4">
  </p>
  <p>
    <a href="https://github.com/PorisRora/Serica/releases/download/v1.0.0/serica-v1.0.0-android-arm64.zip"><img src="docs/brand/download.svg" width="252" alt="Android ARM64 开发包 v1.0.0"></a>
    <a href="docs/ABI.md"><img src="docs/brand/integrate.svg" width="164" alt="开发者接入指南"></a>
    <a href="https://github.com/PorisRora/Serica/releases/tag/v1.0.0"><img src="docs/brand/notes.svg" width="164" alt="1.0.0 发布说明"></a>
  </p>
  <p><a href="docs/COMPARISON.md">官方 E-mote 408 帧对照</a>　·　<a href="docs/MESH.md">曲面与合批数学</a>　·　<a href="https://github.com/PorisRora/Serica/releases/download/v1.0.0/SHA256SUMS.txt">SHA-256</a>　·　<a href="https://github.com/PorisRora/Serica/issues">问题反馈</a></p>
</div>

**Serica（轻绡）** 是以 Rust 独立实现的开源 E-mote（PSB v2–v4 / MDF）动态立绘解算与渲染库（2.16 万行 Rust），完整覆盖二进制容器解析、多时间轴与弹簧物理求值、双三次贝塞尔变形网格，以及 CPU 软件 RGBA8 与 OpenGL ES 双后端合成。

动作求解内核（`serica-motion`）与共享 ABI 定义（`serica-abi`）均启用 `#![forbid(unsafe_code)]`，其中动作内核仅有一项直接依赖（`flate2`）。项目可直接作为 Rust Crate 嵌入，也可构建为仅依赖系统 `libc`/`libm`/`libdl`、16 KiB 页对齐的独立 Android 动态库 `libserica.so`，供 [Selenis（素月）](https://github.com/PorisRora/Selenis) 或其他宿主按需 `dlopen` 加载。

<p align="center">
  <a href="examples/silk.rs"><img src="docs/brand/silk.webp" width="100%" alt="两条飘动的绸带。左侧显示实际投影网格，右侧显示同一帧的 RGBA 合成结果。"></a>
  <br>
  <sub>左：实时投影变形网格　·　右：同帧 RGBA 合成结果。96 帧由 Serica 程序生成，无需外部商业模型，见 <a href="examples/silk.rs">examples/silk.rs</a>。</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/highlights-dark.svg">
    <img src="docs/brand/highlights-light.svg" width="100%" alt="Serica 1.0.0 关键工程指标：0 unsafe 核心与单一依赖、408 帧对拍官方 SDK 口部误差 0.065/255、肩部光流 0.001 到 0.014 px、16 KiB 单动态库。">
  </picture>
</p>

---

## 管线设计与状态解耦

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/flow-dark.svg">
    <img src="docs/brand/flow-light.svg" width="100%" alt="模型资源、角色动作与物理、变形网格、软件与 GLES 渲染">
  </picture>
</p>

Serica 将**只读模型资源、双缓冲事务求解与渲染后端**严格分离：
- **模型共享、实例隔离**：多个 `Actor` 共享同一份只读 `Model` 与图集，各自独立维护时间轴、表情、口型、风场、自动眨眼与弹簧物理历史；
- **双缓冲原子推进**：当前帧姿态保持只读，下一帧全部求值完成后才原子交换缓冲，求值失败直接丢弃未发布状态而不破坏当前显示；
- **推进与取帧分离**：主舞台、头像预览与截图可对同一拍姿态反复采样，重复调用渲染接口不会推进动画时钟。

| 能力领域 | 1.0.0 实现与能力位 | 源码 / 文档 |
| --- | --- | --- |
| **容器与动作内核** | `serica-motion` 启用 `#![forbid(unsafe_code)]` 且仅依赖 `flate2`；支持 PSB v2–v4、MDF、多文件分组挂载与可选 `SR_RETAIN_BC3` | [serica-motion](crates/serica-motion/README.md) |
| **时间轴与物理模型** | 并行/差分/压制时间轴、淡入淡出、变量补间、自动眨眼、弹簧物理、风场与双目立体视差 | [src/player.rs](src/player.rs) |
| **冷启动并行准备** | `SR_CAP_PREPARE_GLES`：工作线程并行解析只读 PSB，主线程同步预热目标 EGL 上下文 | [docs/ABI.md](docs/ABI.md) |
| **双后端渲染输出** | GLES 借用纹理、`SR_CAP_RENDER_CURRENT` 当前颜色缓冲直绘（保留 GLES 3 读写 FBO），以及直通 RGBA8 软件后端 | [src/gles.rs](src/gles.rs) · [src/render.rs](src/render.rs) |
| **长期存档与内存回滚** | 标准 `SERICAP1` 快照不写入缓存与日志；`SR_CAP_CHECKPOINT` 提供 `@checkpoint`/`@rollback` 供宿主回滚内存状态与日志游标 | [docs/ABI.md](docs/ABI.md) |

---

## 与官方 E-mote 3.9.7p3 的逐帧行为与像素对照

在同一 PSB 模型上同时驱动说话口型与肩部动作，于第 16 帧结束后分别触发 **Pass** 与 **Skip**——先立即重画检验当拍边界，再推进一帧检验补间延续与终点状态。参考侧为官方 **E-mote 3.9.7p3**（Windows OpenGL 读回），Serica 1.0.0 在 Linux 软件后端重放完全相同的输入序列：

- **状态逐点一致**：10 条输入分支共 **408 帧**，说话量、嘴型、头部高度、身体高度与运行态全部逐点重合；
- **边界零提前位移**：20 张命令前后边界图当拍位移均为 `0 px`，下一拍肩部光流中位位移误差在 **`0.001–0.014 px`** 区间；
- **像素绝对误差**：口部固定区域（3,348 共同不透明像素）跨 408 帧 RGB 平均绝对差 **`0.0647 / 255`**（最大单帧 `0.0803 / 255`），整幅画面 Alpha 均差 **`0.0185 / 255`**。

### 说话量曲线（Pass vs Skip）

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/speech-dark.svg">
    <img src="docs/brand/speech-light.svg" width="100%" alt="F16 后调用命令。F17 的说话量在 Pass 下为 2.50，Skip 下为 5.00，官方 E-mote 和 Serica 的读数相同。">
  </picture>
</p>

实线为官方 E-mote，圆点为 Serica，虚线标出指令时刻。F17 时 Pass 延续插值至 **2.50**，Skip 直达终点 **5.00**，两端读数完全重合。

### 肩部光流位移

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/shoulders-dark.svg">
    <img src="docs/brand/shoulders-light.svg" width="100%" alt="从 F16 到 F17，Pass 时左右肩下移约 0.60 和 0.71 像素，Skip 时左肩约 10.92–10.93 像素，右肩约 10.31 像素。两端在调用当拍都没有位移。">
  </picture>
</p>

| 指令与区域 | 命令当拍（两端） | 下一拍 · 官方 E-mote | 下一拍 · Serica 1.0.0 |
| --- | ---: | ---: | ---: |
| **Pass · 左肩 / 右肩** | `0 px` | `0.5994 / 0.7141 px` | **`0.5986 / 0.7142 px`** |
| **Skip · 左肩 / 右肩** | `0 px` | `10.9172 / 10.3060 px` | **`10.9314 / 10.3070 px`** |

<sub>注：正式对拍保留两端默认自动眨眼，因随机眨眼相位未锁定，眼部帧会产生差异；关闭自动眨眼诊断时，最大整图单帧均差由 `1.511` 降至 `0.136 / 255`。[查看完整测量方法与原始精度 →](docs/COMPARISON.md)</sub>

---

## 双三次曲面求值与无自交合批判定

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/weights-dark.svg">
    <img src="docs/brand/weights-light.svg" width="100%" alt="双三次贝塞尔曲面中心的权重。中央四个点各占 9/64，边上八个各占 3/64，四角各占 1/64。">
  </picture>
</p>

- **权重分离与 ARM64 NEON 双精度并行**：将静态双三次贝塞尔基函数权重与逐帧变化的控制点分离缓存，在 ARM64 平台以 NEON 两两并行计算顶点，完整保留模型原始网格密度与双精度（`f64`）累加顺序。
- **驱动能力实测与雅可比无自交证明**：半透明网格自交重叠时共用旧背景会产生偏色。Serica 先在当前 GLES 驱动上实测帧缓冲读回能力，并在合批前结合投影与像素取整误差余量检查雅可比矩阵——满足无折返充分条件时直接零拷贝合批，否则自动细分或回退独立绘制。

<details>
<summary>展开双三次曲面公式与核心源码索引</summary>

令 $P_{j,i}$ 表示第 $j$ 行、第 $i$ 列控制点，$u, v$ 分别为列/行参数，曲面点由 16 个控制点加权求和得到：

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/surface-dark.svg">
    <img src="docs/brand/surface-light.svg" width="100%" alt="双三次曲面。P(u,v) 对 16 个控制点求和，每一项为行权重 B(j,3)(v) × 列权重 B(i,3)(u) × 控制点 P(j,i)。">
  </picture>
</p>

其中 $B_{k,3}$ 为三次 Bernstein 基函数。曲面中心处两个方向权重均为 `[1, 3, 3, 1] / 8`，中央四个点各占 `3/8 × 3/8 = 9/64`（合计 **56.25%**）。

[曲面数学文档](docs/MESH.md#曲面求值) · [权重与网格复用](src/mesh.rs) · [NEON 向量求值](src/mesh/packet.rs#L67-L82) · [雅可比自交判定](src/injectivity.rs)

</details>

---

## 模块构成与接入方式

| 层次 | 实现 | 说明 |
| --- | --- | --- |
| **容器与动作** | `#![forbid(unsafe_code)]` Rust · `serica-motion` · 仅依赖 `flate2` | PSB / MDF 解析、模型共享、双缓冲原子求解 |
| **网格引擎** | 双三次贝塞尔曲面 · `f64` · ARM64 NEON | 静态权重复用、保留原始顶点密度与累加顺序 |
| **双后端渲染** | 软件 RGBA8 · OpenGL ES（`glow`） | 支持离屏像素回归与移动端 GPU 纹理/缓冲直绘 |
| **外部接口** | Rust Crate · C ABI 函数表（`serica_rust_v1`） | 运行时校验版本、结构体尺寸与能力位，单库动态加载 |

- **Android ARM64**：下载[预编译 `libserica.so`](https://github.com/PorisRora/Serica/releases/download/v1.0.0/libserica.so) 或[完整开发包](https://github.com/PorisRora/Serica/releases/download/v1.0.0/serica-v1.0.0-android-arm64.zip)（含 16 KiB 页对齐动态库、[C 头文件](include/serica_rust.h)与依赖声明），仅依赖 `libc`/`libm`/`libdl`，支持 Android 9+。宿主通过 `dlopen` 解析 `serica_rust_v1` 并核验 `version`、`size` 与 `features` 后调用。
- **Rust Crate**：从 [`Actor`](src/player.rs) 入手，按需选用 [`render`](src/render.rs) 或 [`gles`](src/gles.rs)；多文件模型按注册顺序传入资源包，主文件置于末尾。

> [!IMPORTANT]
> 从 [v0.1.1（C++）](https://github.com/PorisRora/Serica/releases/tag/v0.1.1) 升级需同步更新调用方与动态库。1.0.0 采用 Rust 版 `serica_rust_v1` 接口，与旧 C++ 动态库二进制不兼容。

<details>
<summary>Rust 示例 · 从模型字节渲染一帧 RGBA</summary>

```rust
use serica::{motion::AtlasStorage, read_group, render, Actor, Result};

fn sample(psb: &[u8], seconds: f32) -> Result<Vec<u8>> {
    let model = read_group(&[psb], AtlasStorage::Decoded)?;
    let mut actor = Actor::new(model)?;
    actor.player_mut().show();
    actor.progress(seconds * 60.0)?;
    let mut rgba = vec![0; 1280 * 720 * 4];
    if let Some(frame) = actor.frame(1280, 720)? {
        render::render(&frame, &mut rgba, 1280 * 4)?;
    }
    Ok(rgba)
}
```

实际播放时复用 `Actor`；多个角色共享同一份 `Model`。每次刷新仅调用一次 `progress`，反复调用 `frame` 不推进时钟。GLES 纹理借用期限与扩展能力位见 [docs/ABI.md](docs/ABI.md)。

</details>

<details>
<summary>本地构建、无屏 GLES 回归与复现绸带动画</summary>

在 Linux / WSL 使用稳定版 Rust；Android 交叉编译需 NDK、`ANDROID_NDK_HOME` 与 `aarch64-linux-android` 目标：

```sh
bash tools/cargo.sh test --workspace --locked --all-targets
bash tools/cargo.sh build --locked --release --lib --features gles --target aarch64-linux-android
```

在安装 Mesa / EGL / GLES 的 Linux 环境下运行完整图形回归：

```sh
EGL_PLATFORM=surfaceless LIBGL_ALWAYS_SOFTWARE=1 RUST_TEST_THREADS=1 \
  bash tools/cargo.sh test --workspace --locked --all-features --all-targets
```

复现首页 96 帧绸带动画（无需外部商业模型，需带 `libwebp_anim` 的 FFmpeg）：

```sh
mkdir -p build
bash tools/cargo.sh run --release --locked --example silk | \
  ffmpeg -v error -f rawvideo -pixel_format rgb24 -video_size 1920x504 \
  -framerate 24 -i - -vf scale=960:252:flags=lanczos -c:v libwebp_anim \
  -quality 80 -loop 0 build/silk.webp
```

</details>

---

[GPL-3.0-or-later](LICENSE) · [CHANGELOG.md](CHANGELOG.md) · [问题反馈](https://github.com/PorisRora/Serica/issues) · [旧版 C++ 归档（legacy-cpp）](https://github.com/PorisRora/Serica/tree/legacy-cpp)

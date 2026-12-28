<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/header-dark.svg">
    <img src="docs/brand/header-light.svg" width="100%" alt="Serica 轻绡">
  </picture>
</p>
<div align="center">
  <p><strong>让 E-mote 立绘动起来的 Rust 渲染库</strong></p>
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
  <p><a href="docs/COMPARISON.md">官方 E-mote 对照</a>　·　<a href="https://github.com/PorisRora/Serica/releases/download/v1.0.0/SHA256SUMS.txt">SHA-256</a>　·　<a href="https://github.com/PorisRora/Serica/issues">问题反馈</a></p>
</div>

**Serica（轻绡）** 让角色说话时能自然眨眼、转头，头发和衣物随动作摆动。宿主传入模型、时间和表情参数，拿到一帧 RGBA 像素或 GLES 纹理。玩游戏可直接安装内置 Serica 的 [Selenis](https://github.com/PorisRora/Selenis)。

<p align="center">
  <a href="examples/silk.rs"><img src="docs/brand/silk.webp" width="100%" alt="两条飘动的绸带。左侧显示实际投影网格，右侧显示同一帧的 RGBA 合成结果。"></a>
  <br>
  <sub>同一帧，左侧看网格，右侧看成像。96 帧均由 Serica 计算，<a href="examples/silk.rs">查看完整 Rust 示例</a>。</sub>
</p>

## 1.0.0 · 一次推进，多处绘制

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/flow-dark.svg">
    <img src="docs/brand/flow-light.svg" width="100%" alt="模型资源、角色动作与物理、变形网格、软件与 GLES 渲染">
  </picture>
</p>

多个角色可以共享一份模型和图集，各自保留动作时钟、表情和物理历史。角色说话时，嘴型跟着输入变化，发丝与衣物随身体摆动。主画面、头像预览和截图都能读取同一拍的姿态，重复取图不会让动作多走一拍。

| 你的宿主需要 | 1.0.0 提供 | 接入入口 |
| --- | --- | --- |
| 从资源包创建角色 | PSB v2–v4、MDF、分组资源、可选保留 BC3 图集 | [模型装载](src/player.rs) |
| 同时调表情与姿态 | 多时间轴、淡入淡出、变量补间、眨眼和物理取点 | [动作求值](crates/serica-motion/README.md) |
| 在 GPU 上显示立绘 | GLES 纹理借用、指定颜色缓冲绘制、遮罩和有序混合 | [GLES](src/gles.rs) |
| 离屏截图或回归 | 直通 Alpha 的 RGBA8 输出，取帧不推进时间 | [软件渲染](src/render.rs) |
| 读档失败后恢复 | 长期存档与内存检查点分开，保留轨道、游标与显示姿态 | [状态接口](docs/ABI.md) |

## 与官方 E-mote 逐帧对照

同一个角色一边说话一边移动肩膀。我们在第 16 帧结束后分别调用 **Pass** 和 **Skip**，先立即重画，再推进一帧。参考画面来自官方 E-mote 3.9.7p3 的 Windows OpenGL 读回记录，Serica 1.0.0 在 Linux 上用软件渲染。

### 说话量怎样变化？

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/speech-dark.svg">
    <img src="docs/brand/speech-light.svg" width="100%" alt="F16 后调用命令。F17 的说话量在 Pass 下为 2.50，Skip 下为 5.00，官方 E-mote 和 Serica 的读数相同。">
  </picture>
</p>

实线是官方 E-mote，圆点是 Serica。虚线标出命令时刻。在这段补间里，Pass 后一拍继续到 **2.50**，Skip 后一拍直接到 **5.00**。两端的读数重合。

### 肩膀在哪一拍移动？

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/shoulders-dark.svg">
    <img src="docs/brand/shoulders-light.svg" width="100%" alt="从 F16 到 F17，Pass 时左右肩下移约 0.60 和 0.71 像素，Skip 时左肩约 10.92–10.93 像素，右肩约 10.31 像素。两端在调用当拍都没有位移。">
  </picture>
</p>

**命令当拍，两边都没有提前移动。** 下一拍，Pass 时左右肩只移动了不到 1 像素，Skip 时都下移了约 10 像素。图中测的是画面位移，单位为像素。

10 个分支共 **408 帧**，嘴型、说话量、头部高度、身体高度和动画状态都逐点一致。口部 RGB 平均绝对差约为 **0.065 / 255**。两边自动眨眼的时机仍有差异。

[查看测量方法、原始精度和眨眼差异 →](docs/COMPARISON.md)

## 一块网格怎样变成会飘的绸带？

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/weights-dark.svg">
    <img src="docs/brand/weights-light.svg" width="100%" alt="双三次贝塞尔曲面中心的权重。中央四个点各占 9/64，边上八个各占 3/64，四角各占 1/64。">
  </picture>
</p>

左图的圆越大，控制点的权重就越高。在曲面中心，四个中央控制点合计贡献 **56.25%**。移动其中一个中央点 16 个单位，保持其他点不变，中心就会跟着移动 2.25 个单位。

Serica 把不变的权重和变化的控制点分开。ARM64 用 NEON 两两并行计算顶点，保留双精度的求值顺序与模型网格密度。前一级变形改变采样位置时，受影响的权重重新计算。

<details>
<summary>展开公式与透明图层合批条件</summary>

令 $P_{j,i}$ 表示第 $j$ 行、第 $i$ 列的控制点。横坐标 $u$ 选择列权重，纵坐标 $v$ 选择行权重。每个点的贡献等于行权重、列权重和控制点向量的乘积。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/surface-dark.svg">
    <img src="docs/brand/surface-light.svg" width="100%" alt="双三次曲面。P(u,v) 对 16 个控制点求和，每一项为行权重 B(j,3)(v) × 列权重 B(i,3)(u) × 控制点 P(j,i)。">
  </picture>
</p>

这里 $B_{k,3}$ 是三次 Bernstein 基函数。曲面中心的两组权重都是 `[1, 3, 3, 1] / 8`，所以一个中央点的权重是 `3/8 × 3/8 = 9/64`。[查看完整公式](docs/MESH.md#曲面求值) · [对照 Rust 的逐行求值](src/mesh/packet.rs#L67-L82)

**两片绸带交叉时，为什么不能随意合批？**

后画的绸带需要读到前一条画完的颜色。若直接共用一份旧背景，交叉处就会变色。

Serica 会先检查当前图形驱动的读取能力。在需要判断网格是否自交时，它将三角形映射到同一坐标系，给投影和像素取整留出误差余量，再检查雅可比矩阵。满足充分条件时，可证明这一片没有折返。无法证明时继续细分，必要时单独绘制。

[曲面与权重复用](src/mesh.rs) · [向量求值](src/mesh/packet.rs) · [网格自交判定](src/injectivity.rs) · [实现和限制](docs/MESH.md)

</details>

## 技术栈

| 环节 | Serica 1.0.0 | 宿主获得的能力 |
| --- | --- | --- |
| 模型和动作 | Rust · `serica-motion` · `flate2` | 读取 PSB 和 MDF，模型资源可在角色间共享。 |
| 动态网格 | 双三次贝塞尔曲面 · 双精度 · ARM64 NEON | 复用不变的曲面权重，仍按模型原有密度求值。 |
| 成像 | 软件 RGBA8 · OpenGL ES · `glow` | 离屏读取像素，或让宿主直接合成纹理。 |
| 接口 | Rust API · C ABI 函数表 | 以 `serica_rust_v1` 查询实际能力，Android 可直接加载动态库。 |

[与官方 E-mote 的实现对照](docs/COMPARISON.md#implementation) · [依赖清单](Cargo.toml)

## 开始接入

- **Android ARM64**　可直接使用[预编译动态库](https://github.com/PorisRora/Serica/releases/download/v1.0.0/libserica.so)。开发包包含 `libserica.so`、[C 头文件](include/serica_rust.h) 和依赖声明。支持 Android 9 及以上。加载后核验 `serica_rust_v1` 返回的版本、表大小和能力位。
- **Rust**　从 [Actor](src/player.rs) 开始，按需选择 [RGBA](src/render.rs) 或 [GLES](src/gles.rs)。多文件模型依次传入资源库，主文件放在最后。

> [!IMPORTANT]
> 从 [v0.1.1](https://github.com/PorisRora/Serica/releases/tag/v0.1.1) 升级请同时更新调用方和动态库。旧 C++ 接口不能与 Rust 函数表混用。

<details>
<summary>Rust 示例 · 从模型字节渲染一帧 RGBA</summary>

下面的 Rust 示例用调用方提供的模型字节创建角色，并用软件渲染出一帧 RGBA 像素。多文件模型先传入资源包，最后传主模型。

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

实际播放时复用 `Actor`。多个角色可以共享同一份 `Model`，各自保留时间轴、物理历史和临时网格。每次更新只推进一次，反复调用 `frame` 不会推进动画。GLES 纹理属于创建它的上下文，借用期限见 [ABI 约定](docs/ABI.md)。

</details>

<details>
<summary>本地构建 · 运行测试和复现绸带动画</summary>

在 Linux 或 WSL 下使用稳定版 Rust。Android 交叉编译需要 NDK、`ANDROID_NDK_HOME` 和 `aarch64-linux-android` 目标。

```sh
bash tools/cargo.sh test --workspace --locked --all-targets
bash tools/cargo.sh build --locked --release --lib --features gles --target aarch64-linux-android
```

在有 Mesa、EGL 和 GLES 的 Linux 环境还可以执行完整图形测试。

```sh
EGL_PLATFORM=surfaceless LIBGL_ALWAYS_SOFTWARE=1 RUST_TEST_THREADS=1 \
  bash tools/cargo.sh test --workspace --locked --all-features --all-targets
```

首页示例使用程序生成的纹理和曲面，无需外部模型。安装带有 `libwebp_anim` 的 FFmpeg 后运行下面的命令。演示以每秒 24 帧编码，宿主播放节拍由调用方决定。

```sh
mkdir -p build
bash tools/cargo.sh run --release --locked --example silk | \
  ffmpeg -v error -f rawvideo -pixel_format rgb24 -video_size 1920x504 \
  -framerate 24 -i - -vf scale=960:252:flags=lanczos -c:v libwebp_anim \
  -quality 80 -loop 0 build/silk.webp
```

</details>

---

[GPL-3.0-or-later](LICENSE) · [版本变化](CHANGELOG.md) · [问题反馈](https://github.com/PorisRora/Serica/issues) · [C++ 归档](https://github.com/PorisRora/Serica/tree/legacy-cpp)

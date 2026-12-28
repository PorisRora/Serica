<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/header-dark.svg">
    <img src="docs/brand/header-light.svg" width="100%" alt="Serica 轻绡">
  </picture>
</p>
<div align="center">
  <p><strong>让 E-mote 立绘动起来的 Rust 渲染库</strong></p>
  <p>Android ARM64　·　PSB v2–v4　·　GLES</p>
  <p><a href="https://github.com/PorisRora/Serica/releases/download/v1.0.0/serica-v1.0.0-android-arm64.zip"><img src="docs/brand/download.svg" width="236" alt="下载 Serica 1.0.0 安卓 ARM64 开发包"></a></p>
  <p><a href="docs/ABI.md">宿主接入</a>　·　<a href="docs/COMPARISON.md">官核对照</a>　·　<a href="https://github.com/PorisRora/Serica/releases/tag/v1.0.0">版本与校验</a></p>
</div>

**Serica（轻绡）** 让角色说话时能自然眨眼、转头，头发和衣物随动作摆动。宿主传入模型、时间和表情参数，拿到一帧 RGBA 像素或 GLES 纹理。玩游戏可直接安装内置 Serica 的 [Selenis](https://github.com/PorisRora/Selenis)。

<p align="center">
  <a href="examples/silk.rs"><img src="docs/brand/silk.webp" width="100%" alt="两条飘动的绸带。左侧显示实际投影网格，右侧显示同一帧的 RGBA 合成结果。"></a>
  <br>
  <sub>同一帧，左侧看网格，右侧看成像。用 Serica 生成的 4 秒循环，<a href="examples/silk.rs">查看完整 Rust 示例</a>。</sub>
</p>

## 从模型到屏幕

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/flow-dark.svg">
    <img src="docs/brand/flow-light.svg" width="100%" alt="模型资源、角色动作与物理、变形网格、软件与 GLES 渲染">
  </picture>
</p>

- **多人同屏**　共享只读模型和图集，每个角色保留自己的动作时钟、表情和物理历史。
- **说话与眨眼**　宿主传入口型变量，时间轴继续处理眨眼和动作过渡。同一拍画两次，嘴型只推进一次。
- **发丝和衣物**　从当前姿态取物理锚点，沿父子层级传播形变，再把贴图投影到网格上。
- **换场与读档**　保存可恢复的角色状态。模型和 GL 纹理由宿主管理，上下文重建后重新绘制。

## 和官方方案相比

官方 Android SDK 与 Artemis Rev3294 中都能观察到贝塞尔曲面和网格细分。Serica 独立实现了相同类型的演出，把重复使用的部分与每拍变化的部分分开计算。

| 环节 | 官方侧观察 | Serica 1.0.0 |
| --- | --- | --- |
| 时间 | Step、Skip 和 Pass 的生效时机有别 | 分开推进与取帧，每拍更新插值和物理 |
| 网格 | 曲面变换可见单精度向量运算 | 双精度计算，ARM64 上用 NEON 两两并行 |
| 叠色 | 重叠处的颜色受绘制顺序影响 | 探测驱动读回能力，按覆盖区域分段绘制 |

**25 组动作 · 1,016 个采样点**　用 1.0.0 重放同一模型，口型、说话量、头身变量、动画状态和轨道数与 Rev3294 记录逐点一致。发丝等物理量的最大绝对差约 `0.000255`，单位为模型变量。

在开发期双人立绘对照中，两个播放器都达到 60 Hz。Rust 版进程少用约 72 MiB 内存，渲染线程每次呈现多用约 0.53 ms CPU。这是模拟器上的整机结果。[查看测量方法和限制 →](docs/COMPARISON.md)

## 绸带背后的数学

一块双三次贝塞尔曲面由 **4 × 4 个控制点** 决定。网格上位置为 $(u,v)$ 的点可以写成

$$
P(u,v)=\sum_{i=0}^{3}\sum_{j=0}^{3} B_i^3(u)\,B_j^3(v)\,P_{ij}
$$

控制点 $P_{ij}$ 随动作变化。如果采样位置和坐标域没变，16 个权重就能继续用。前一级形变改变了采样位置时，Serica 从变化处重新计算。这样能复用计算结果，同时保留原网格密度。

<details>
<summary>两片半透明绸带交叉时，为什么不能随意合批？</summary>

后画的绸带需要读到前一条画完的颜色。若直接共用一份旧背景，交叉处就会变色。

Serica 会先检查当前图形驱动的读取能力。在需要判断网格是否自交时，它将三角形映射到同一坐标系，给投影和像素取整留出误差余量，再检查雅可比矩阵。满足充分条件时，可证明这一片没有折返。证明不成立时继续细分，必要时单独绘制。

[曲面与权重复用](src/mesh.rs) · [向量求值](src/mesh/packet.rs) · [网格自交判定](src/injectivity.rs) · [实现和限制](docs/MESH.md)

</details>

## 开始接入

- **Android ARM64**　开发包包含 `libserica.so`、[C 头文件](include/serica_rust.h) 和依赖声明。支持 Android 9 及以上。加载后核验 `serica_rust_v1` 返回的版本、表大小和能力位。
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

实际播放时复用 `Actor`。多个角色可以共享同一份 `Model`，各自保留时间轴、物理历史和临时网格。每次更新只推进一次，重复调用 `frame` 不会推进动画。GLES 纹理属于创建它的上下文，借用期限见 [ABI 约定](docs/ABI.md)。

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

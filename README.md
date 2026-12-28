<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/serica-dark.png">
    <img src="docs/brand/serica-light.png" width="238" alt="Serica 轻绡">
  </picture>
  <p><strong>面向 E-mote 的 Rust 动态立绘库</strong></p>
  <p>PSB v2–v4　·　RGBA　·　OpenGL ES</p>
  <p><a href="https://github.com/PorisRora/Serica/releases/download/v1.0.0/serica-v1.0.0-android-arm64.zip"><img src="docs/brand/download.svg" width="236" alt="下载 Serica 1.0.0 安卓 ARM64 开发包"></a></p>
  <p><a href="https://github.com/PorisRora/Serica/releases/tag/v1.0.0">更新说明</a>　·　<a href="docs/ABI.md">接入指南</a>　·　<a href="include/serica_rust.h">C 头文件</a></p>
</div>

**Serica（轻绡）** 读取 PSB 模型，根据宿主提供的时间推进动作和物理模拟，生成网格，再输出 RGBA 像素或 GLES 纹理。上方开发包适用于 Android ARM64。玩游戏请直接安装内置 Serica 的 [Selenis 播放器](https://github.com/PorisRora/Selenis)。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/flow-dark.svg">
    <img src="docs/brand/flow-light.svg" width="920" alt="一份 PSB 模型可以给多个角色使用。每个角色独立推进时间轴与物理，生成网格后交给软件或 GLES 绘制。">
  </picture>
</p>

## 选择接入方式

| 使用场景 | 入口 |
| --- | --- |
| Rust 项目直接调用 | [模型与角色](src/player.rs) · [动作接口](crates/serica-motion/README.md) |
| Android ARM64 [开发包](https://github.com/PorisRora/Serica/releases/download/v1.0.0/serica-v1.0.0-android-arm64.zip) | [动态库接口](docs/ABI.md) · [C 头文件](include/serica_rust.h) · [Rust ABI 定义](crates/serica-abi/src/lib.rs) |
| 自行管理渲染 | [网格与缓存](docs/MESH.md) · [软件合成](src/render.rs) · [OpenGL ES](src/gles.rs) |

> [!IMPORTANT]
> 从 [v0.1.1](https://github.com/PorisRora/Serica/releases/tag/v0.1.1) 升级时，请同时更新宿主和动态库。1.0.0 使用 `serica_rust_v1` 函数表，无法直接替换旧版 C++ 库。宿主应检查版本、表大小和可选能力位。

## 取一帧角色画面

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

## 构建与验证

在 Linux 或 WSL 下使用稳定版 Rust。Android 交叉编译需要 NDK、`ANDROID_NDK_HOME` 和 `aarch64-linux-android` 目标。

```sh
bash tools/cargo.sh test --workspace --locked --all-features --all-targets
bash tools/cargo.sh build --locked --release --lib --features gles --target aarch64-linux-android
```

产物为 `build/target/aarch64-linux-android/release/libserica.so`。模型与参考实现需自行准备，仓库不包含商业模型或私有 SDK。

[数值与像素对照](tools/reference/README.md) · [GLES 验证](tools/reference/GLES.md) · [版本变更](CHANGELOG.md) · [校验和](https://github.com/PorisRora/Serica/releases/download/v1.0.0/SHA256SUMS.txt)

---

[GPL-3.0-or-later](LICENSE) · [反馈问题](https://github.com/PorisRora/Serica/issues) · [旧版 C++ 源码](https://github.com/PorisRora/Serica/tree/v0.1.1)

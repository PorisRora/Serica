<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./docs/brand/logo-dark.png">
    <img src="./docs/brand/logo-light.png" alt="Serica" width="320">
  </picture>
</p>

<p>
  <a href="https://github.com/PorisRora/Serica/actions/workflows/ci.yml"><img src="https://github.com/PorisRora/Serica/actions/workflows/ci.yml/badge.svg" alt="Serica Linux CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-blue.svg" alt="License: GPL-3.0-or-later"></a>
  <img src="https://img.shields.io/badge/C%2B%2B-17-00599C.svg" alt="C++17">
  <img src="https://img.shields.io/badge/GLES-2%20%2F%203-5586A4.svg" alt="OpenGL ES 2 / 3">
</p>

# Serica（轻绡）

Serica（轻绡）是 E-mote（PSB v2 / v3 / v4）动态立绘格式的独立 C++17 兼容渲染库，提供模型解析、播放器状态与时间轴、CPU 直线 RGBA8 渲染以及可选的 OpenGL ES（GLES2 / GLES3）GPU 渲染器。**不包含任何商业游戏资产。**

- **协议**：GNU General Public License v3.0 or later（`GPL-3.0-or-later`，详见 [LICENSE](LICENSE)）
- **配套引擎**：[Selenis（素月）](https://github.com/PorisRora/Selenis)

---

## 核心特性与性能设计

- **完整动态立绘解算**：支持 PSB v2 / v3 / v4 文档读取、MDF 解压、层级网格组合、多时间轴混合与过渡、自动眨眼、骨骼物理摆动、风场与立体视角控制。
- **双后端与缓存复用**：
  - 提供 CPU 直线 RGBA8 参考渲染与 OpenGL ES（GLES2 / GLES3）GPU 渲染器；
  - GPU 路径内置纹理池复用、网格变形缓存（grid cache）与帧签名去重，减少静态或微变姿态下的重复网格重建与显存分配开销。
- **跨平台数值一致性**：对物理、网格组合、风场、眨眼与控制图等核心翻译单元强制禁用浮点融合收缩（GNU/Clang `-ffp-contract=off`，MSVC `/fp:strict`），保障 ARM64 与 x86_64 姿态解算一致。
- **轻量按需加载 ABI**：Android 端构建为 16 KiB 页对齐共享库 `libserica.so`（支持 `-DSERICA_THIN_LTO=ON`），导出带版本与结构体尺寸校验的 `serica_query_runtime_api`（`serica::runtime_abi_v1`），允许宿主按需 `dlopen` 而不增加无 E-mote 场景的启动与内存负担。

---

## 桌面构建与安装

```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release --parallel
cmake --install build --config Release --prefix install
```

在下游工程中通过 CMake 引入：

```cmake
find_package(Serica CONFIG REQUIRED COMPONENTS Motion)
target_link_libraries(my_app PRIVATE Serica::Motion)
```

- 包含 `<serica/motion.hpp>`，通过 `read_psb_model` 读取模型并调用 `make_psb_surface_producer` 创建动画实例。
- 设置 `-DSERICA_GLES=ON` 可同时启用 `Serica::Gles` GPU 渲染器（桌面端需 pkg-config 可见的 EGL/GLES 开发包；Android 端使用 NDK 系统库）。

---

## Android 共享库集成

在 Android 上使用 NDK r28 与 `-DANDROID_STL=c++_shared` 构建并安装：

- 安装产物提供 `libserica.so` 及 `Serica::Motion` / `Serica::Gles` / `Serica::Headers` 目标；
- 支持按需加载的宿主（如 [Selenis](https://github.com/PorisRora/Selenis)）可仅在编译期链接 `Serica::Headers`，运行时通过 `dlopen("libserica.so")` 解析 `<serica/runtime_api.hpp>` 中的 `serica_query_runtime_api`（校验 `serica::runtime_abi_v1` 版本与结构体尺寸）后使用。

---

## 许可

Serica 源码采用 **GNU GPL-3.0-or-later**（见 [LICENSE](LICENSE)）。

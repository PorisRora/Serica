# Linux 离屏 GLES 逐帧对照

该工具使用 Mesa 的 surfaceless 平台和 RGBA8 pbuffer，无需桌面窗口。它动态加载系统的 `libEGL.so.1` 和 `libGLESv2.so.2`，沿用项目已有的 `gles` 可选依赖。每个采样点只调用一次 `Actor::frame`，CPU 光栅器和 GLES 渲染器依次消费这一份网格与绘制计划。观察用 FBO 临时接入 GLES 返回的纹理，按 RGBA8 读回并上下翻转。不修改播放时钟，不将画面写入磁盘。

## 使用

在 Linux 或 WSL 下进入 Serica-Rust 根目录。依赖需已进入项目离线缓存。以下命令分别演示纯合成、单模型与目录采样，可以按目标选用。`MODEL_DIR` 指向现有模型目录。

```bash
bash tools/reference/gles.sh --fixtures
bash tools/reference/gles.sh --no-build "$MODEL_DIR/model.psb"
bash tools/reference/gles.sh --no-build --frames 14 "$MODEL_DIR"
```

如需在一次运行中采集两类数据，传 `--fixtures` 和模型路径。未指定路径时默认运行合成场景。仅构建时首个参数用 `--build-only`。已构建后首个参数用 `--no-build`。可用 `LIBGL_ALWAYS_SOFTWARE=1` 要求 Mesa 使用软件实现，报告应以 `driver.log` 记录的实际实现为准。软件光栅化、桌面驱动和 Android 真机的结论需要分开记录。

| 参数 | 用途 |
| --- | --- |
| `--es auto` | 默认先请求 ES 3，失败后请求 ES 2。也可指定 `--es 2` 或 `--es 3`。驱动实际提供的版本见日志。 |
| `--width W --height H` | 模型视口默认 640×480。第 10 帧起最大为 384×304。各轴支持 1–4096。 |
| `--frames N` | 每个模型默认采集 14 帧，可取 1–1024。第 14 帧起继续按每拍 0.5 帧推进。 |
| `--limit N` | 按文件路径排序去重后取前 N 个。可传多个文件或目录，目录仅枚举当前层的 PSB 与 MDF，排除链接和 `dummy.psb`。 |
| `--bc3` | 让模型加载器保留 DXT5 块，CPU 仍解码为 RGBA8。驱动是否直接使用压缩采样由渲染器能力决定。默认两端使用解码图集。 |
| `--strict` | 只要任一原始 RGBA 字节不同就返回 2。默认报告测量值，不隐含误差容限。 |
| `--require-native` | 有 CPU 绘制后上传纹理的帧就返回 2。含渐变或空间效果的场景可能按设计走该路径。 |

## 覆盖

- 23 个程序生成的非对称小场景各有 4 帧，尺寸 97×81。包括透明边缘、遮罩、变形曲面、四角渐变，以及模式 0–4、256–269 的整帧叠加。比较首次绘制、同一姿态复绘、亚像素平移与旋转、缩放与灰度调色。
- 外部模型使用固定种子并关闭自动眨眼，优先播放待机或首条循环动作。默认序列包含同帧复绘、嘴型、说话幅度、转头、Step、Skip、零时间推进、Pass、尺寸变化、位移、旋转、着色和存档恢复。
- `gles` 代表渲染器原生网格路径，驱动本身可能是 llvmpipe。单独的 `cpu_upload` 表示渲染器先在 CPU 求得结果再上传纹理。这类帧可以验证上传和读回，不能用于证明片元着色器的实现正确。若所有帧均未执行原生绘制，程序明确返回跳过。

## 回执

`build/reference/gles-<UTC>-<随机后缀>/` 下的 `driver.log` 记录版本、设备、失败和执行计数，`inputs.sha256` 记录探针和探针源码摘要，`exit.txt` 记录退出码。仅 `frames.tsv` 的 `scope=sample` 行是逐帧样本。`groups.tsv` 单列汇总，便于检查以下分组。

- `route` 按执行路径汇总。各路径的帧数可相加。
- `signature` 按完整的颜色混合模式集合、遮罩、渐变、细分、空间效果和保留 BC3 标记分组。相同路径内各签名互斥。
- `contains` 对含指定效果的整帧统计，同一帧可进入多个组，不能据此断定误差由其中某个效果单独造成。
- `phase` 按操作阶段汇总。比较 `cold` 和 `repeat` 可查看布局、图集和顶点位置流的复用。

`max_abs` 是 0–255 范围的通道最大绝对差。峰值位置为左上原点的零基像素坐标，汇总行的模型、帧、阶段和尺寸对应峰值样本。完全相同时坐标为 -1。`mae` 为全部 RGBA 分量的平均绝对差。`gt1`、`gt4` 分别计数任一通道差异大于 1、4 的像素。另列 Alpha 和预乘 RGB 的平均误差，所有分组平均值以实际像素数加权。

`visible` 表示 Alpha 大于零，`partial` 表示 Alpha 在 1–254 之间。`coverage_iou` 是两端可见区域交并比，均空时取 1。另列 CPU 可见而 GLES 透明的 `lost_coverage` 及反向的 `gained_coverage`。任一端半透明或可见性不同即计入 `edge_pixels`。两端均透明时隐藏 RGB 的差异单列为 `hidden_rgb_changed`。`non_clear` 使用完整清屏值判断，有助发现空画面。

`position_bytes`、`layout_uploads`、`layout_bytes`、`atlas_uploads`、`draw_calls`、`triangles`、`backdrop_copies` 和 `gpu_masks` 都是逐次提交的计数增量。计划中的网格、顶点、遮罩数量和操作数分列。`bc3_atlases` 统计计划中保留压缩块的图集引用，不能据此推断驱动必然使用硬件解码。`shader_rejected_frames` 是渲染器报告着色器拒绝标记的帧数。所有回执限本地使用。

退出码 0 表示请求的采样完成，1 表示执行错误，2 表示未满足显式严格条件，77 表示平台、库、离屏上下文或原生绘制路径不可用。遇到 77 应记录跳过及日志原因，不计为通过。
## 帧缓冲读取诊断

在 Linux 上设置 `SERICA_FETCH_TRACE=1` 后运行，日志会保留着色器编译或链接错误、2×2 合成探针的帧缓冲完整性、GL 错误码和 16 个读回字节。只记录合成探针像素。驱动声明支持 `GL_EXT_shader_framebuffer_fetch` 时，ES 3 上先试 ESSL 300 的显式可读写颜色输出，再试 ESSL 100 的 `gl_LastFragData`。ES 2 直接从后一种开始。探针分别在一次绘制内和两次绘制之间检查重叠片元，两行均要求精确获得 RGBA (192, 48, 0, 255)。任意不符就改用下一候选，最终保留复制背景的路径。

日志中的 `mesh fetch ESSL` 为通过像素检查的版本。0 表示没有可用的直接读取程序，仍应结合 `cpu_frames` 与 `backdrop_copies` 判断实际路径。`shader_rejected_frames` 仅统计驱动曾声明可尝试该扩展但所有候选均被拒绝的帧。新版表中 `peak_cpu_alpha`、`peak_gles_alpha` 为最大通道误差所在像素的两端 Alpha。`visible_max` 只统计任一端 Alpha 非零的像素。若要核对 Mesa 的 ES 2 分支，可用 `MESA_GLES_VERSION_OVERRIDE=2.0` 配合 `--es 2`，并确认日志显示实际版本为 ES 2.0。

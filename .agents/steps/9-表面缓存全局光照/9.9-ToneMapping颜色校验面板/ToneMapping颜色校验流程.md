# ToneMapping 颜色校验面板：功能流程导读

调整自动曝光和 Tone Mapping（色调映射，把高动态范围 HDR 亮度压进显示器 0～1 区间）参数时，光靠肉眼很难判断问题出在哪一环：天空发白到底是进入曲线前的亮度偏高，还是曲线增益设太大？室内发暗到底是测光不准，还是高光压缩过猛？步骤 9.9 引入的颜色校验面板，就是在后处理链的前、中、后三个位置实时采集直方图，让颜色分布一目了然。本文讲清它的数据流、模块分工、关键取舍和踩过的坑；逐任务的详细记录见 [段 README](README.md) 与同目录 `9.9.1`～`9.9.9`。

> **核心判断：颜色校验在 LDR 画面刚写完、SMAA 抗锯齿开始前插入一次轻量的 GPU 计算统计，把原始 HDR、曝光后的校色输入和最终显示颜色三个阶段压成一张 28.8 KB 的计数表，再统一回读给 UI 面板、BRP 远程接口和 CSV 校验脚本共用。**

> 演进提示：本文记录的是步骤 9.9 的直方图校验面板与基础曝光标定流程。后续步骤 11.9 在后处理链上进一步扩展了色彩分级与昼夜预设，可参考 [11.9 ColorGrading 与 TOD 预配置](../../11-代码学习和结构优化/11.9-ColorGrading与TOD预配置/README.md)。

## 一、三个采样域与一帧里的数据流

先解释几个关键术语：

- **EV（曝光值）**：以 2 为底的对数亮度标尺，每增加 1 EV 代表物理亮度翻倍，每减少 1 EV 代表减半。
- **ACES**：一种常用的电影感色调映射曲线，会在高光区柔和收拢亮度并适度降低饱和度。
- **SMAA**：一种基于图像边缘检测的后处理抗锯齿算法。
- **CbCr（色度平面）**：把画面亮度剥离后，专门反映红/蓝偏向与饱和度分布的二维坐标图。

后处理链路与三个直方图采样域（A / B / C）的关系如下：

```text
HDR 原始画面 (RGBA16F) ──┬────────────────────────────► A 域：原始 HDR，log2 轴 −16…+8 EV
                         │
Bloom 辉光 ──► 相加 ──► × exposure_scale ──► B 域：校色输入，同一 log2 轴
                         │   （tonemap_input_color，画面合成与颜色校验共用）
                         ▼
               ACES / Narkowicz 曲线 ──► × 校色强度 ──► LDR (RGBA8 线性)
                                                           │
                                                           ├──► C 域：sRGB 编码后 0…1 轴 + CbCr 色度图
                                                           ▼
                                                     SMAA 抗锯齿 → swapchain（写入 SRGB 视图时做显示编码）
```

GPU 录制与 CPU 回读分两条路径配合：

- **GPU 统计录制**：每帧在 `post_chain.record_to_ldr` 里，等 LDR 纹理刚转成 `SHADER_READ_ONLY`（`color_to_sampled`）之后、SMAA 开始之前，只要满足 `enabled || once` 且后处理链处于开启状态，就会依次录下：用 `vkCmdFillBuffer` 清空 `bins` 计数缓冲 → 同步屏障 → 派发 `cs_main` 计算着色器（8 × 8 线程组，每线程采 1 个点，横纵步长 stride = 4）→ 插入从计算写入到传输读取（`COMPUTE/SHADER_WRITE → TRANSFER/TRANSFER_READ`）的屏障。
- **CPU 回读与消费**：UI 面板以 8 Hz 频率调用 `ColorScopeReader::refresh`，远程接口 `color_scope_get` 则直接调 `ColorScopeTargets::read_bins`。两条路径底层都走一次性的拷贝命令：把设备显存里的 `bins` 拷进 CPU 可读的中转缓冲（staging buffer），读回后解析成同一个结构体 `ColorScopeSnapshot`。面板绘图、BRP 读数和 Python CSV 复核脚本全部消费这一份解析结果，没有第二套解析逻辑。

## 二、模块边界与文件分工

| 所属层次 | 文件路径 | 核心职责 |
|---|---|---|
| 着色器公共段 | `shaders/common/tonemap_shared.wgsl` | 定义 `BloomParams`（6 个 `f32`）、`exposure_scale_of`、`tonemap_input_color` 与 `apply_tonemap_strength`——画面输出与直方图统计共用同一份公式 |
| 直方图内核 | `shaders/post/color_scope.wgsl` | 三域采样、对数/线性分箱、CbCr 色度统计、五类溢出/异常计数、线程组内标量合并与头信息写入 |
| 管线与资源 | `render/passes/post/color_scope.rs` | 布局常量、管线与描述符集、`ColorScopeTargets`、录制结构 `ColorScopeDraw`、快照 `ColorScopeSnapshot` 与 8 Hz 节流读取器 `ColorScopeReader` |
| 后处理链 | `render/passes/post/post_chain.rs` | 新增可选的 `color_scope` 字段，在 LDR 布局转换之后、SMAA 之前插入录制 |
| 帧调度 | `driver/host/frame/post.rs` | `color_scope_draw` 负责双开关门控（`enabled`/`once` 且后链开启）、绑定资源、帧首更新并组装录制包 |
| 启动初始化 | `driver/host/init.rs`、`driver/host/mod.rs` | 创建资源、管线与布局，接入初始化链并注册配置和读取器 |
| 契约登记 | `render/layout_registry.rs`、`render/mod.rs` | 把新布局注册进描述符契约测试清单并对外导出 |
| 调试界面 | `overlay/tool_window/color.rs`、`tool_window/mod.rs` | 实现「颜色校验」标签页、`ToolPage::Color` 入口、直方图与 CbCr 图像缓存 |
| 远程控制 | `remote/features/color_scope.rs`、`remote/mod.rs` | 提供 `color_scope_set` 与 `color_scope_get` 两个 BRP 接口 |
| 自动复核 | `tools/color_scope_check.py` | 自动校验三域总样本数守恒、EV 轴对齐、采样总数以及 B 域均值对齐，并导出 CSV |

## 三、六项关键设计决定

1. **B 域（校色输入）全工程只保留一份公式**
   把曝光缩放和 Bloom 叠加抽进 `tonemap_shared.wgsl`，避免直方图自己重写一遍算式导致两边结果慢慢对不上。抽取范围刻意不包含曲线本身和调试模式分支，防止公共模块膨胀成第二个后处理入口。
2. **`bins` 计数表必须放在设备本地显存（`DeviceStorage`）**
   最初放在 CPU 可见内存（`HOST_VISIBLE`）上跑百万级原子加法时，GPU p95 耗时直接飙到 **40 ms**；切到设备本地显存后，改成 GPU 填充清零加着色器自己写头信息，彻底压掉了跨总线原子争用。
3. **8 Hz 刷新节流放在读取器，不放在 UI 面板**
   面板只声明“我需要最新快照”，多久回读一次由 `ColorScopeReader` 统一控制；BRP 远程查询通过 `force` 绕过节流直接取数，复核脚本则用 `--once` 做单帧采样。
4. **单帧开关 `once` 在录制阶段立刻复位**
   保证单帧采样只触发一次 GPU 计算，不会因为界面还没重绘就连续跑好几帧。
5. **`tonemap_strength >= 1.0` 时直接提前返回**
   浮点数 `mix(x, y, 1.0)` 在硬件上不一定逐位等于 `y`；提前返回能确保默认强度为 1.0 时，输出画面与改动前逐位完全一致。
6. **室内标定中 `key` 与 `gain` 必须成对联动**
   送进色调映射曲线的室内亮度正比于 `key × gain`，只动其中一个就会让整套室内画面整体偏亮或偏暗；天空发白的问题必须靠调低曝光下限 `min_scale` 来解决（这也是 [9.9.9 室内外曝光标定](9.9.9-室内外曝光标定.md) 的核心依据）。

## 四、实现中踩过的七个坑

- **头区基址偏移错位**：Rust 侧和着色器侧各自写了一份域起始下标（`0 / 1029 / 2058` 对比 `16 / 1045 / 2074`），导致面板把开头的曝光元数据当成直方图画了出来；后来补上单元测试把两边偏移严格锁死一致。
- **RGB 分通道直方图与亮度共用同一段窗口**：最初四个通道都加进了同一段 256 槽，导致亮度总计数变成真实样本数的 4 倍；加上 `CHANNEL_STRIDE` 把各通道间隔开才解决。
- **C 域零值样本被重复记了两遍**：在 `add_unit_axis` 和 `cs_main` 里各统计了一次，总样本莫名多出 1,824；把所有计数统一收拢到 `cs_main` 一处后恢复准确。
- **B 域均值和自动曝光测光值固定差一个偏移**：两者按定义正好相差 $\log_2(\text{exposure\_scale})$，把复核期望值修正为 $\text{avg\_log2} + \log_2(\text{scale})$ 后完全吻合。
- **三个工具链与版本细节**：线程组共享内存的原子数组无法通过当时的 `spirv-val` 校验；naga 30 中 push constant 的关键字已改为 `var<immediate>`；ash 0.38 里缓冲拷贝的流水线阶段叫 `TRANSFER` 而不叫 `COPY`。
- **egui 0.36 `ScrollArea` 默认挤压底部图片**：它的布局策略倾向优先压扁内容而不是出滚动条；需要显式设置 `set_max_height(f32::INFINITY)` 并改用 `painter().image` 手动绘制色度图。
- **`tools/__pycache__` 污染 Cargo 工作区**：根 `Cargo.toml` 的 `tools/*` 通配会把 Python 缓存目录当成 crate，跑完脚本必须禁用或清理字节码缓存。

## 五、以后想扩展时从哪下手

- **想增加一个新的采样域（例如单独统计 Bloom 输出）**：依次修改 `color_scope.wgsl`（加新基址 `BASE_D`）、`color_scope.rs`（加缓冲段与枚举）、`ColorScopeSnapshot`（加读取接口）、`overlay/tool_window/color.rs`（加绘制区）和 `tools/color_scope_check.py`（加总样本守恒校验）。同时更新 `bins` 总长度常量——内置单元测试会检查 `16 + 3 × 1029 + 4096 == 7199`，漏改任何一处都会立刻报错提醒。
- **想调整 EV 坐标轴范围**：Rust 侧的 `COLOR_SCOPE_AXIS_MIN_EV` / `SPAN_EV` 与着色器侧的 `AXIS_MIN_EV` / `BIN_PER_EV` 必须同步修改，`axis_bin_ev` 单测会自动抓住两边不一致。
- **想进一步压低性能上限**：先在关闭状态下测出干净基线，再按“增大 stride → 共享内存归并 → 降低刷新频率到 4 Hz”的顺序逐级降配，不要轻易动 `bins` 内存布局。

## 六、三次提交的代码改动统计

按 `git show --stat` 统计，步骤 9.9 由三次清晰提交构成：

### 1. 主体落地（`00f873e3b`，24 个文件，+2156 / −40 行）

| 文件 | 改动行数 | 说明 |
|---|---|---|
| `shaders/common/tonemap_shared.wgsl` | +49 | 新增色调映射公共函数片段（初版 `BloomParams` 含 5 个 `f32`） |
| `shaders/post/color_scope.wgsl` | +165 | 新增三域直方图计算着色器 |
| `shaders/post/present_tonemap.wgsl` | 34 | 删除本地重复结构体，改为导入公共段 |
| `render/passes/post/color_scope.rs` | +747 | 新增管线、显存资源、快照解析、节流读取与命令录制 |
| `overlay/tool_window/color.rs` | +506 | 新增「颜色校验」UI 页与 CbCr 纹理缓存 |
| `remote/features/color_scope.rs` | +191 | 新增 `color_scope_set` / `color_scope_get` 两个远程接口 |
| `tools/color_scope_check.py` | +255 | 新增三域守恒与 CSV 复核脚本 |
| `driver/host/frame/post.rs` / `frame.rs` / `init.rs` / `mod.rs` | 56 / 11 / 27 / 11 | 接通后处理输入字段、门控组装与初始化注册 |
| `overlay/tool_window/mod.rs` / `render/core/record/compute.rs` | 33 / 28 | 接入新标签页；补充二维计算派发助手 `dispatch_grid` / `record_grid` |
| `render/passes/post/bloom.rs` / `exposure.rs` / `gbuffer_targets.rs` | 21 / +6 / +7 | 增加 `tonemap_strength` 字段；暴露曝光状态缓冲与共享线性采样器 |
| `remote/features/render_settings.rs` | 19 | `bloom_set` 支持并校验 `tonemap_strength` |
| `layout_registry.rs` 等 7 个胶水文件 | 5 / 8 / 1 / 9 / 4 / 1 / 2 | 完成契约登记、模块导出、后链挂载、方法注册及滑杆范围扩展到 `0.5..=16` |

### 2. 设备本地显存与步长优化（`d290a144f`，5 个文件，+163 / −93 行）

把 `bins` 迁移到 `DeviceStorage`、去掉 CPU 侧写头与临时 `scratch` 缓冲、在 `color_scope.wgsl` 里用 `var<immediate>` 传入帧号并在线程组内合并标量计数、补齐 `TRANSFER` 阶段屏障，同时把采样步长调整为 stride = 4 并同步更新 `color_scope_check.py` 的样本期望。

### 3. 室内外默认曝光标定（`a811d55e3`，2 个文件，+41 / −22 行）

把 `exposure.rs` 的默认参数调整为 `key = 0.01305`、`min_scale = 0.05` 并同步重写注释和单元测试；把 `bloom.rs` 的默认 `gain` 调整为 `6.13`，让室内保持同等亮度的同时让室外蓝天不再过曝发白。

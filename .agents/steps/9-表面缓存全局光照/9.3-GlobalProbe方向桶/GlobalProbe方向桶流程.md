# GlobalProbe 方向桶：从捕获到着色求值

9.2 已经能把天空投影成一组 9 系数的二阶球谐函数（SH-L2）来照亮场景了，那为什么 9.3 还要多做一套“GlobalProbe 16 方向桶”？原因在于后面 9.7 要实现的表面缓存全局光照（SCGI）把每个表面光斑（patch）存成一阶球谐（RGBL1），而超出缓存覆盖范围的远景需要一种**同格式的方向光照兜底**。9.3 把整圈天空按方向切成 16 个桶，每桶存一组一阶球谐，顺着 9.2 的脏帧烘焙链一起算完，并在着色时通过开关在 SH-L2 和 16 方向桶之间自由切换。

**GlobalProbe 16 方向桶不是带位置信息的空间缓存，也不包含任何物体遮挡；它只是把同一份天空环境贴图换成了 16 组按方向分桶的一阶球谐查表格式，默认环境漫反射依然保持 9.2 的 SH-L2。**

## 整体数据流

GlobalProbe 直接搭在 9.2 的烘焙顺风车上，复用同一张已经捕获好的天空立方体贴图 `mip 0`：

```text
天空参数 / 太阳方向与颜色 / 相机海拔
   │  经 9.2 的 sky_hash 计算哈希
   ▼
[参数变脏且过了 0.1 s 节流窗口] ──► 第 ② 段烘焙链（record_bake）
   │  1. sky_capture  ─► 捕获清晰天空到 cubemap mip 0（256 × 256 × 6）
   │  2. sh_project / sh_reduce / sh_check ─► 算 SH-L2 系数（144 B）与自检统计
   │  3. global_probe（9.3 新增）─► 16 方向桶 × 32 半球样本 ─► 写入 probe 缓冲（1 KB）
   │  4. prefilter    ─► 生成高光预滤波 mip 1..8
   ▼  链尾屏障：等待计算写完，切换 cubemap 为只读采样态
每帧 UBO 的 ibl_mode 开关 ─────────┐
                                   ▼
不透明延迟合成 / 透明前向（group 4：b3 绑 SH-L2，b4 绑 GlobalProbe 16 桶）
   │  ibl_mode == 0：调用 sh_irradiance（9.2 的 SH-L2）
   │  ibl_mode == 1：用八面体映射找到桶号 direction_to_bucket_index(n, 4) → 调用 probe16_eval
   ▼
输出环境漫反射 × ibl_intensity（环境高光两条分支完全共用 9.2 的预滤波 cubemap + DFG LUT）
```

配套的远程调试（BRP）和排查手段也一并补齐了：

- `ibl_stats.probe16`：返回 6 个坐标轴方向以及全部 16 个桶中心的能量汇总。
- `ibl_census probe`：回读完整的 64 个浮点数值与 16 条桶中心方向。
- `frame_dump`：把最终后处理输出的 LDR（低动态范围）画面直接拷回 CPU 写成 PPM（无压缩位图）图片，用于锁屏或自动化测试取证。
- 调试模式 `mode 11`：把屏幕每个像素所属方向桶的中心颜色直接画出来，肉眼检查八面体切桶边界是否正确。

## 八面体切桶与一阶球谐怎么算

这里有两个核心概念：

- **八面体映射（octahedral mapping）**：一种把三维单位球面上的方向折叠压平到二维正方形 $[0, 1]^2$ 的数学映射。把这张二维正方形横竖各切 4 份，就得到 $4 \times 4 = 16$ 个覆盖整圈球面的方向桶。9.5 和 9.7 的表面缓存也复用同一份公共映射代码（`shaders/common/octahedral.wgsl`）。
- **一阶球谐（RGBL1）**：每个方向桶存 4 个 RGB 颜色向量——1 个代表平均亮度的常数项 `L0`，加上沿 X、Y、Z 三个方向记录明暗梯度的 `L1x`、`L1y`、`L1z`。

具体投影时，每个桶由 1 个 GPU 计算线程独立完成：

1. 根据线程编号 `bucket = gid.x`（范围 0～15）反算出这个桶的中心法线方向。
2. 在该中心法线对应的半球面上，取 **32 个分层中点样本**去采样 `cubemap mip 0`。这里特意选“分层中点”而不是简单的 `i / N` 起点采样——实测如果用 `i / N`，在常量天空下算出来的能量会系统性偏低 1.6%，换成分层中点就准确了。
3. 累加所有样本的光强 $\sum L$ 以及加权方向光强 $\sum L \cdot \omega$，再乘上预先合并好的常数权重：

$$
W_l = \frac{2\pi}{N} \cdot A_l \cdot Y_l^2
$$

其中 $N = 32$，$A_l$ 是余弦卷积因子，$Y_l$ 是球谐归一化系数。把常数提前折进存下来的 4 个向量里后，着色器读取时直接做四次乘加就能得到最终辐照度，省掉了运行时重复乘常数。

## 一帧里的完整走读

1. **启动建资源**：初始化时创建 1 KB 的 probe 缓冲（**storage buffer**，着色器可直接读写的显存缓冲）、`IBL_GLOBAL_PROBE_SET_DESC` 描述符集布局（绑定 `mip 0`、采样器和 probe 缓冲）以及 `GLOBAL_PROBE_PIPELINE` 计算管线；同时把帧级采样描述符集的第 4 号绑定槽（`b4`）指向这份 probe 缓冲。默认模式 `ibl_mode = 0`（仍走 SH-L2）。
2. **首帧清零**：不论 IBL 开没开，第一帧都会把 SH、stats 和 probe 三块缓冲统一用 `fill_buffer` 填成 0，并插一道内存屏障，保证后续任何读取都不会撞上未初始化的显存垃圾值。
3. **天空变脏时同步重算**：一旦 `sky_hash` 发生变化且跨过 0.1 秒节流窗口，第 ② 段的烘焙链会按顺序录完 `sky_capture` → SH 投影链 → **`global_probe`（仅 1 次派发、16 个线程）** → `prefilter`，每一步之间配齐同步屏障。
4. **着色阶段二选一**：不透明延迟合成和透明前向着色器都会先调用 9.2.8 的 `ibl_normal` 把法线翻向观察者一侧；接着按 `ibl_mode` 决定走 `sh_irradiance` 还是 `direction_to_bucket_index(n, 4)` + `probe16_eval`；算出来的漫反射辐照度乘上朗伯系数和 `ibl_intensity`。镜面高光部分不区分模式，一律走 9.2 路径。
5. **调试视图与读回**：切到 `mode 9`（仅 IBL 漫反射）或 `mode 10`（仅 IBL 高光）时自动跟随当前 `ibl_mode`；切到 `mode 11` 直接可视化 16 个方向桶的颜色分布。远程调用 `ibl_stats` 时会一次性拷贝读回 SH、stats 和 probe 三块缓冲；调用 `frame_dump` 则把后处理末端的 LDR 图拷回 CPU 存成 PPM 文件。

## 稳态与边界行为

- **稳态运行**：天空参数、太阳和海拔不变时，`sky_hash` 不变，烘焙链整段跳过，延迟合成和透明前向只读常驻的缓冲，零额外 GPU 开销。
- **IBL 关闭（默认状态）**：帧 UBO 里 `ibl_enabled = 0`，不透明和透明着色器退回常量 `albedo × ambient`，probe 缓冲停在初始化零值，不参与计算。
- **天空关闭**：沿用 9.2.8 规则，`ibl_enabled` 联动关闭，环境光退回常量，GlobalProbe 同样不会重烘。
- **首次捕获之前**：probe 缓冲内容全为 0，`ibl_stats` 报告捕获次数为 0、各桶能量为 0；就算此时切到 `ibl_mode = 1`，算出来的漫反射也是确定的 0，不会出现随机花屏。
- **首帧前调用 `frame_dump`**：第一帧还没画完时，LDR 目标图仍处于未初始化布局，此时强行读回会触发 Vulkan 验证层报错。按诊断口约定，外部脚本应等宿主稳定出图后再抓帧。

## 三个刻意做的简化取舍

在参考 Unity 方案落地 9.3 时，做了三处面向工程简洁度的取舍：

1. **一桶一线程串行采 32 次，不用 `groupshared` 组内归约**：总共只有 $16 \times 32 = 512$ 次纹理采样，在现代显卡上耗时几乎可以忽略不计；用单线程循环换来了零工作组共享内存、零组内屏障，代码更短更不容易出同步 bug。
2. **每桶存 `4 × vec4`（64 B/桶，总计 1 KB）**：比 Unity 紧凑塞进 48 B/桶多花了 256 字节显存，但换来着色器读写时对齐工整，不需要手工拆包拼包。
3. **默认保持 SH-L2 不切换**：经实测 A/B 对比，单纯看天空环境光时，16 方向桶相对 SH-L2 既没有明显画质提升也没有引入伪影；因此默认沿用 SH-L2，把 16 方向桶保留为与 9.7 SCGI 表面光斑对齐格式、充当 Volume 外兜底的组件。

## 步骤 9.3 的文件分工与现行代码演进

步骤 9.3 共新增 4 个核心文件（330 行）并扩展了 14 个已有文件：

| 文件（9.3 阶段路径） | 职责说明 |
|---|---|
| `shaders/common/octahedral.wgsl`（新增） | 八面体球面↔二维映射与桶索引的 GPU 唯一实现，自带边界钳位，供 9.3 / 9.5 / 9.7 共用 |
| `shaders/scene/ibl/global_probe.wgsl`（新增） | 16 桶一阶球谐投影计算着色器，采用分层中点采样并提前折叠积分常数 |
| `src/render/passes/ibl/octahedral.rs`（新增） | 上述八面体映射与求值公式的 CPU 镜像实现，附带 4 条单元测试 |
| `src/remote/census/frame_dump.rs`（新增） | 锁屏与自动化测试用的帧抓取接口，把 LDR 图落盘为 PPM P6 |
| `src/overlay/tool_window/ibl.rs`（新增） | 调试窗口的“环境光照 IBL”页面，提供总开关、强度滑块和漫反射编码二选一 |
| `src/render/passes/ibl/environment.rs` 与 `mod.rs` | 扩展 probe 缓冲、描述符集、管线、初始化清零、烘焙链派发和帧集 `b4` 绑定 |
| `shaders/common/ibl.wgsl`、`gbuffer_composite.wgsl`、`transparent_forward.wgsl` | 引入 `octahedral` 片段，增加 `probe16_eval`、按 `ibl_mode` 二选一分支与 `mode 11` 可视化 |
| `layout_registry.rs`、`frame_uniform_table.rs`、`render_mode.rs` | 登记新描述符集与管线，新增 `RenderMode::ProbeBuckets`（模式 11，总计 12 种模式） |
| `core/target/color.rs`、`passes/post/smaa.rs`、`remote/features/ibl.rs` | 给颜色目标加上 `TRANSFER_SRC` 方便回读，补齐 `readback_ldr` 和 BRP 统计/普查字段 |

> 现行代码提示：步骤 13 之后，IBL 已拆成 `src/render/passes/ibl/` 下的 `config/`、`resources/`、`passes/`、`port/` 四层和 `ibl_gpu.rs`，`layout_registry` 移至 `src/render/registry/`，帧循环移至 `src/driver/render_loop/`。现行结构请参考[代码阅读路线](../../../docs/阅读路线/路线.md)，GlobalProbe 与 SCGI 格子系统的衔接可进一步看[SCGI 全景与数据流](../../../docs/笔记/SCGI/01-全景与数据流.md)。

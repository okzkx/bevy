# MASK 材质：丢弃片元不是混合，成本由填充量决定

在 Emerald 场景里，树叶一开始被画成了一块块实心方片。材质文件里明明标了 `MASK`（镂空裁切），渲染器当时却只看 `base_color.a < 1` 来决定物体进不进透明层。树叶的材质基础 alpha 因子是 `1`，于是整片树叶都按不透明物体画了出来。

补上“alpha 低于阈值就丢弃片元”的裁切后，树叶轮廓立刻正常了，但阴影绘制耗时却从约 5.7 ms 暴涨到 24.2 ms，帧率掉到 23 fps。同一次改动触发了两个隐藏代价：裁切让整条阴影管线失去了 early-Z（在运行片元着色器之前先做深度测试，被挡住的片元直接跳过），而且一开始把裁切铺到了全部四级阴影级联上。

**MASK 的本质是按阈值丢弃片元，而不是半透明混合；留下来的片元照常写深度、不需要排序，但只要着色器里出现丢弃指令，整条管线就会失去 early-Z，开销跟着被光栅化的片元总数走，而不是跟着物体数量走。**

## 三种 alpha 模式：裁切与混合是两回事

glTF 用 `alphaMode` 把材质分成三种模式，核心区别在于“要不要做半透明颜色混合”：

| 模式 | 片元怎么处理 | 是否写深度 | 是否需要排序 | 典型用途 |
|---|---|---|---|---|
| `OPAQUE` | 忽略 alpha，整片按实心画 | 写 | 不需要 | 绝大多数不透明实体 |
| `MASK` | `alpha < cutoff` 的片元直接丢弃，其余按不透明画 | 存活片元写 | 不需要 | 树叶、草丛、花瓣、铁丝网、镂空招牌 |
| `BLEND` | 把 alpha 交给混合方程，与背景颜色按比例叠加 | 通常不写（透明层只测深度不写深度） | 需要按物体远近排序 | 玻璃、烟雾、柔边半透明物体 |

这里说的“透明层”，指的是专门画半透明物体、最后再和背景做颜色混合的那一遍绘制。

`MASK` 拿来和阈值比较的 alpha，由贴图通道和材质因子相乘得到：

```text
alpha = baseColorTexture.a × baseColorFactor.a
if (alpha < alphaCutoff) discard;   // 既不写颜色，也不写深度
```

其中 `alphaCutoff` 来自 glTF 材质，默认值是 **0.5**（Bevy 的 glTF 加载器默认也是 `unwrap_or(0.5)`）。Unity 里的 Cutout / Alpha Clipping、Unreal Engine 里的 Masked 模式加 Opacity Mask Clip Value，和 glTF 的 `MASK` 是完全相同的概念；平时说的“MASK 裁切”“alpha test”“cutout”，指的都是同一个操作。

实际排查时，有三个细节最容易混淆：

- **MASK 不是“只要 alpha 小于 1 就变半透明”**。它只做非黑即白的二选一：要么完全消失，要么按实心绘制。哪怕 `baseColorFactor.a = 0.8`，只要 `0.8 × tex.a >= cutoff`，画出来依然是实心的。
- **区分 MASK 和 BLEND，只看要不要逐像素半透明混合**。树叶的边缘允许硬切，用 MASK 最合适；玻璃需要连续变化的透光度，只能用 BLEND。
- **`AlphaToCoverage` 在单采样管线下退化为 `Mask(0.5)`**。它原本依赖 MSAA（多重采样抗锯齿，一个像素内部取多个子样本），靠覆盖子样本的比例做出柔和边缘。当前渲染管线每个像素只有 1 个样本，所以分类时直接把它折算成阈值为 `0.5` 的 MASK 裁切。

## discard 会让整条管线失去 early-Z

MASK 裁切在着色器里对应一条 `discard` 语句（编译到 SPIR-V——Vulkan 使用的着色器中间字节码——后对应 `OpKill` 等丢弃指令）。

只要片元着色器（FS，Fragment Shader，负责计算每个像素最终颜色的程序）里包含 `discard`，GPU 驱动就不能再放心地执行“先比深度、通过测试再跑片元着色器”的优化，因为这个片元到底会不会写深度，必须等片元着色器跑到 `discard` 之后才能确定。整条渲染管线因此退化成 late-Z（先跑完片元着色器，最后再做深度测试），所有被光栅化出来的片元都必须硬着头皮跑完一遍片元着色器。

更麻烦的是，这个退化针对的是**整条管线**，而不是单个材质。如果把不透明物体和 MASK 物体塞进同一条管线里一起画，**原本不需要裁切的不透明物体也会失去 early-Z，跟着白跑大量片元着色器**。第一次修复时把 `discard` 直接加进了唯一的阴影深度管线，就是因为这个原因把耗时放大了四倍多。

## 裁切必须放在屏幕导数计算之后

在 G-buffer（延迟渲染的几何缓冲，先将反照率、法线和材质参数写进多张贴图，后续再统一算光照）写入阶段，法线贴图依赖屏幕空间导数（`dpdx`、`dpdy`，通过相邻 2×2 像素块的差值求变化率）现场算出切线空间坐标系（TBN），而不依赖模型顶点自带切线。

GPU 计算屏幕空间导数时，会以 2×2 像素为一组同步执行；如果其中几个像素提前被 `discard` 退出了，同组里的像素就会出现分支不一致，辅助像素（helper invocation，GPU 为算导数而陪跑的同组调用）算出来的导数结果就是未定义的。

因此着色器里的书写顺序必须严格遵守：**先算完屏幕导数和贴图采样所需的梯度，再执行 `discard`**，绝不能一进片元着色器就先把像素丢掉。

## 固定采样 mip 0 会让远处镂空边缘闪烁

裁切阈值对 mip（纹理的多级渐远缩小图，距离越远自动取越小的那一级）非常敏感。远处树冠上的一个屏幕像素可能同时覆盖了好几片叶子和它们之间的空隙：

- 如果强行锁定在最高分辨率的 mip 0 采样，镜头稍微一动，采样点就可能在某一片叶子的实心处和缝隙处来回跳，镂空边缘会剧烈闪烁，看起来像一片噪点。
- 改用隐式 LOD 采样（`textureSample`，让 GPU 根据屏幕导数自动选择合适的 mip 层级）后，远处像素拿到的是多片叶子平均后的 alpha 覆盖率，画面就稳定得多。

这也是 Unity 贴图导入选项里 “Mip Maps Preserve Coverage” 要解决的问题——在生成各级 mip 时尽量维持原本的镂空面积比例。在 `ash_renderer` 里，`base_color` 与自发光贴图统一采用隐式 mip 采样；金属度/粗糙度与遮蔽贴图也已切回 `textureSample`；法线贴图因为在 `gbuffer_write.wgsl` 里位于 `discard` 之后（处于非一致控制流中，不能直接调隐式采样），则使用 `textureSampleGrad(..., dpdx(uv), dpdy(uv))` 显式传入前面提前算好的 UV 导数。

## 阴影必须用同一套裁切规则，否则叶子镂空、影子成块

如果主画面做了 MASK 裁切，但生成阴影深度图（shadow depth，只记录遮挡深度的那一遍绘制）时没裁切，就会出现“树叶看起来是镂空的，投在地上的影子却是实心方块”的穿帮效果。

因此，阴影片元着色器必须使用和主画面完全一致的判定公式（`alpha = tex.a × factor.a` 对比同一个 `alphaCutoff`）。但这也会带来显著的填充率压力：级联阴影（CSM，按相机远近分成四层不同精度的阴影图）每级动辄 `1536²` 到 `2048²`，地被植物和树冠在太阳视角下层层叠叠，`discard` 关掉 early-Z 之后，同一块阴影纹素（texel，阴影图上的像素）上的反复覆盖（overdraw，多个三角形叠画在同一像素上）全都要照单全收。

裁切运算本身不贵，贵的是它在多大的投影面积上被重复执行。解决办法非常直接：

1. **隔离管线**：不透明物体留在没有片元着色器的纯深度管线里，继续享受 early-Z；只有 MASK 物体进带贴图采样的裁切管线。
2. **近精远简**：只在看得清镂空轮廓的近处级联做 MASK 裁切，更远的级联让 MASK 物体按实心画，省掉远处大量无意义的树叶填充开销。

## MASK 在 ash_renderer 中的完整流转

### 材质记录与分类规则

每个材质的 GPU 记录目前为 80 B，其中第 52 字节和第 56 字节存放 alpha 语义（第 60 字节还存了双面渲染等材质标志位）：

```text
alpha_mode:   0 = Opaque / 1 = Mask / 2 = Blend
alpha_cutoff: Mask 模式的裁切阈值，其余模式填 0
```

CPU 侧的统一分类函数是 `material_alpha_fields`（位于 `ash_renderer/src/render/resident/tables/instance_records.rs`，由 `instance_table.rs` 重导出）：

- `AlphaMode::Mask(c)` → `MASK`，阈值 `c`；
- `AlphaMode::AlphaToCoverage` → `MASK`，阈值 `0.5`（单采样退化）；
- `Blend` / `Premultiplied` / `Add` / `Multiply` → `BLEND`；
- `Opaque` → `OPAQUE`。

决定一个物体进不进透明层的函数是 `material_is_transparent`：

- `BLEND` 类材质一律进透明层；
- `OPAQUE` 材质保留了兼容旧数据的回退规则（如果 `base_color.a < 1` 也会被放进透明层）；
- **`MASK` 材质永远不进透明层**，哪怕它的 `base_color.a < 1`，也留在不透明通道里按阈值裁切。

GPU 侧 `ash_renderer/shaders/common/instance.wgsl` 里的同名函数 `material_is_transparent` 与 CPU 侧逐条保持一致。

### 五个下游着色器与 CPU 参照

整个渲染管线里有五个着色器直接消费这套分类规则：

| 着色器路径 | 作用 |
|---|---|
| `ash_renderer/shaders/gpu_driven/build_indirect.wgsl` | 透明物体在不透明间接绘制命令中把 `instance_count` 置 0，避免重复绘制 |
| `ash_renderer/shaders/scene/transparent/transparent_collect.wgsl` | 只收集需要半透明混合的物体，MASK 物体不进入 |
| `ash_renderer/shaders/scene/shadow/shadow_build.wgsl` | 透明物体不投影；MASK 物体按级联设置分流到裁切命令缓冲或回退到不透明缓冲 |
| `ash_renderer/shaders/scene/gbuffer/gbuffer_write.wgsl` | MASK 物体在片元着色器里采样 `base_color`，低于阈值执行 `discard` |
| `ash_renderer/shaders/scene/shadow/shadow_write_mask.wgsl` | 阴影深度写入时采用同一套 alpha 裁切公式 |

只要其中任何一处漏改，就会出现“画面上看到的是镂空、阴影或透明层却当成另一类物体”的错乱。同时，`ash_renderer/src/remote/` 里的 CPU 参照检查（如透明物体计数、透明排序检查、实例环材质解码校验）也必须同步这套判断标准。

### 两条独立的阴影深度管线

阴影深度绘制最初只有一条不带片元着色器的纯深度管线（享受完整的 early-Z）。引入 MASK 裁切后，深度写入被拆成了两条独立管线（配置与录制位于 `ash_renderer/src/render/passes/shadow/passes/depth_pass.rs`）：

- **不透明阴影管线**（`shadow_write.wgsl`）：只有顶点着色器，没有片元着色器，只绑定实例描述符集和阴影描述符集（描述符集是把缓冲和贴图交给着色器的一组绑定句柄），完整保留 early-Z。
- **MASK 阴影管线**（`shadow_write_mask.wgsl`）：额外绑定无绑定纹理表（bindless，着色器通过整数槽号直接索引任意贴图）。顶点着色器把 UV 坐标和每个三角形恒定的材质索引（`flat` 插值）传给片元着色器，片元着色器采样 alpha 并按阈值执行 `discard`。

命令组装由计算着色器 `ash_renderer/shaders/scene/shadow/shadow_build.wgsl` 完成（宿主端位于 `ash_renderer/src/render/passes/shadow/passes/cull_build.rs`，缓冲定义位于 `ash_renderer/src/render/passes/shadow/resources/buffers.rs`）。它会按材质的 `alpha_mode` 把绘制命令分别写入不透明命令缓冲和 MASK 命令缓冲。绘制每个级联时，CPU 通过间接绘制（indirect draw，参数直接从 GPU 写好的缓冲读取）分别提交一次不透明绘制和一次 MASK 绘制。这样一来，不透明物体完全不用承担 `discard` 的代价。

### 级联裁切范围的演进：从硬编码单级到按画质档位配置

最初完成 MASK 阴影拆分时，`shadow_build.wgsl` 里用了一个固定常量 `MASK_SHADOW_CASCADES = 1`：

- 只有最近的 `cascade 0` 走 MASK 裁切，近处的树叶影子保持精细的叶状镂空；
- 更远的 `cascade 1~3` 把 MASK 物体并回不透明命令缓冲按实心绘制，而不是直接不画影子——因为远处的树如果完全不投射阴影，看起来会像浮在半空中；按实心回退既保住了接地感，又避开了远处大面积的裁切填充开销。

不过，只切 `cascade 0` 也会在约 9 m 的级联交界处让树影突然从精致的镂空变成实心黑块。在后续的 Shadow v2 升级中（详见 [Shadow v2 方向光级联阴影与接触阴影](Shadow_v2方向光级联阴影与接触阴影.md)），这一策略进一步改成了按画质档位动态下发 `push.mask_cascades`（定义在 `ash_renderer/src/render/passes/shadow/config/quality.rs`）：

- **Low 档**：`1` 级（仅 `c0` 裁切）；
- **Medium / High 档**：`2` 级（`c0 + c1` 裁切，兼顾中近景树影连续性）；
- **Ultra 档**：`3` 级（`c0..c2` 裁切）。

同时，`shadow_write_mask.wgsl` 改用 `textureSampleBias(..., -0.5)` 在一致控制流内执行带轻微负偏置的自动 mip 采样，既保住叶缘锐度，又消除了原先固定采样 mip 0 造成的高频闪烁。

## 资产校验只看一条：baseColor 贴图的 alpha 是否在抠形状

glTF 规范允许创作者给任何材质随意标上 `MASK` 或 `BLEND`，所以“文件格式合法”不代表“渲染语义正确”。判断一个材质该用哪种 alpha 模式，核心只看 `baseColor` 贴图的 alpha 通道分布：

| 贴图 alpha 直方图特征 | 应使用的模式 | 原因 |
|---|---|---|
| 大量 `0` 和 `255`，中间半透值很少（接近二值） | `MASK` | 典型的树叶、草片等镂空卡片 |
| 全是 `255`（没有任何透明像素） | `OPAQUE` | 标了 MASK 也不会触发裁切，纯属白耗性能 |
| 连续平滑过渡，包含大量中间值 | `BLEND` | 玻璃、薄纱、渐变半透明材质 |
| 贴图全 `255`，但 `baseColorFactor.a < 1` | `BLEND` | 通过材质因子表达整体均匀半透明 |

按照这条规则扫描 Emerald 场景（day 与 dusk 两份 glTF）后，一共查出了 18 处典型错误：

- **9 个无效的 MASK**：包括 `FlowerStem_05/06`、`Planter`、`foliage_ground_cover` 及其 `_1~_4`、`Grass_Patterned`。它们的贴图 alpha 全是 `255`，永远不会触发裁切，却被白白送进了裁切管线。
- **2 个漏标的 OPAQUE**：`Boston_Fern_Fiddlehead.DoubleSided`（80% 像素 alpha 为 `0`）和 `Cards.DoubleSided`（78% 像素 alpha 为 `0`）。贴图明明在抠形状，材质却标成不透明，结果永远显示为方片。
- **7 个无效的 BLEND**：4 个 `Glass_Roof_Awning`、`Glass_Signs`、`Sheleg_Glass_Sign` 和 `glass`。它们的 `factor alpha` 是 `1`，贴图 alpha 也全是 `255`，文件里也没有折射或体积传输扩展，没有任何可混合的透明度，只会白白占用透明层。

仓库里的批量修复工具是 `tools/fix_gltf_alpha.py`。它会统计贴图 alpha 直方图（全透明像素占比超过 5% 视为抠形，阈值固定为 `0.5`），只修改 `alphaMode` 和 `alphaCutoff`，支持 `--dry-run` 预览清单，改写前会自动备份到 `.temp/gltf_alpha_backup/`，且可以安全重复运行。实测对 Emerald 两份文件各修复 18 处，再次运行需要修复的数量归零；引擎侧的透明实例计数 `transparent_rows_gpu` 从 18 降到 0，Vulkan 校验层零报错（零 VUID）。

处理资产时还要记住两件事：

- 这批 glTF 由 Blender 导出，脚本改的是导出后的文件，重新导出会被覆盖。彻底解决需要在 `.blend` 源文件里改好材质，或者把脚本挂进导出后的自动处理流程。
- 引擎可以在加载时做一层保护（比如检测到贴图不含有效 alpha 时自动降级回 OPAQUE，现成的 BCn 块压缩纹理导入阶段已有 `has_alpha` 探测可复用），但程序兜底不能替代正确的资产规范。

## 那次返工留下的实测数据与八条经验

下面这组对比数据记录了 MASK 裁切落地过程中的四次迭代。其中第一版是在近景机位测得的，第二、三、四版都在同一默认机位下测得，可以直接横向对比：

| 版本 | 阴影实现方式 | `gpu_shadow` p50 耗时 |
|---|---|---|
| 修复前 | 纯深度管线，无裁切（树叶呈方片） | 约 5.7 ms（历史基线） |
| 第一版 | 唯一阴影管线直接加 `discard`，4 级联全裁切 | **24.2 ms**（近景），帧率 23 fps |
| 第二版 | 拆出不透明与 MASK 两条管线，但 4 级联仍全裁切 | **20.2 ms** |
| 第三版 | 只在 `cascade 0` 裁切，远级联完全不画 MASK 物体 | **5.0 ms** |
| 第四版 | 只在 `cascade 0` 裁切，远级联退回不透明实心绘制 | **8.2 ms**（整帧耗时 17 ms，约 59 fps） |

这轮排查总结出八条可以直接复用的工程经验：

1. **画面问题和性能问题分开查**。“树叶变方片”是缺少裁切，“帧率掉到 23 fps”是裁切放错了管线和级联范围。第一版只看了截图觉得画面对了就收工，漏看了各阶段耗时，直接导致后面返工。
2. **材质分流看 `alpha_mode`，别只看 `factor alpha`**。旧代码只凭 `base_color.a < 1` 判透明，同时漏掉了 `factor alpha = 1` 的树叶（MASK）和玻璃（BLEND）。模式代表材质的渲染语义，因子只是一个缩放乘数。
3. **加 `discard` 前先问清楚“这条管线里还画了谁”**。只要不透明物体和裁切物体共用管线，大家的 early-Z 都会一起失效；正确做法是把裁切单独拆进专用管线。
4. **评估裁切开销看像素填充量，别只看物体数量**。场景里 MASK 物体只有几百个，但铺满 4 张阴影图后的重叠光栅化吃掉了 20 ms。
5. **远距离优先降级替代，不要直接消失**。远级联彻底不画 MASK 阴影虽然能把耗时压到 5.0 ms，但远处的树会丢掉脚底阴影、显得浮空；退回实心轮廓只多了约 3 ms，视觉观感却自然得多。
6. **导数顺序和 mip 采样属于正确性，不是可选项**。把 `discard` 写在屏幕导数之前会引发未定义行为；把贴图锁死在 mip 0 会让远处边缘持续闪烁。
7. **资产必须单独检查，格式合法不等于语义正确**。Emerald 的 18 处材质错误就是靠直方图机械扫出来的，批量修复脚本必须支持预览、备份和重复执行。
8. **改动 GPU 分类逻辑时，同步更新所有 CPU 参照代码**。透明与裁切判定同时存在于绘制列表组装、间接命令、透明收集以及多个检查接口中；漏改一处，通过 BRP（Bevy Remote Protocol，从外部查询和调试运行中程序的远程协议）做一致性检查时就会出现假通过或误报。

## Unity 与 Unreal Engine 的共通点与差异

主流商业引擎在底层拆分思路上是一致的：

- **Unity URP（通用渲染管线）**：ShadowCaster 阶段只有在开启 `_ALPHATEST_ON` 变体时才会采样 alpha 并调用 `AlphaDiscard`，普通不透明材质走独立的无裁切变体。
- **Unreal Engine**：Masked 材质同样走单独带透明度掩码（opacity mask）的阴影深度变体；在远距离开销控制上，UE5 的 VSM（Virtual Shadow Maps，虚拟阴影图）按屏幕可见需求按页分配阴影贴图，并把静态页跨帧缓存起来，把 Masked 裁切成本摊薄到多帧中。

`ash_renderer` 拆分不透明/MASK 双管线的做法与两家一致；目前没有虚拟阴影页缓存，因此采用“近级联精细裁切 + 远级联实心回退 + 跨帧级联缓存”的务实组合。

## 复现与验证方式

```bash
# 代码编译与单测校验
cargo clippy -p ash_renderer --all-targets -- -D warnings
cargo test -p ash_renderer --lib

# 资产侧检查（先预览清单，确认无误再写盘）
python tools/fix_gltf_alpha.py --dry-run assets/emerald/emerald_square_day/EmeraldSquare_Day.gltf
python tools/fix_gltf_alpha.py assets/emerald/emerald_square_day/EmeraldSquare_Day.gltf

# 运行后通过 BRP（端口 15702）核对关键指标
# ash_renderer/perf_stats      → gpu_shadow_ms / gpu_gbuffer_ms / frame_wall_ms
# ash_renderer/cluster_census  → transparent_rows_gpu
# ash_renderer/draw_stats      → command_count / visible_count
```

验收必须同时看两项：**看画面截图**确认树叶和树影的镂空形状，**看分段 GPU 耗时**确认阴影阶段没有出现性能回归。只看图容易漏掉 20 ms 的开销暴涨，只看耗时则会漏掉树叶变方片的问题。

## 当前边界与未实现项

- **AlphaToCoverage**：只有在开启 MSAA 多重采样时才能在不损失 early-Z 的前提下获得软边；当前单采样下统一映射为 `Mask(0.5)`。
- **细节贴图的 mip 滤波已补齐**：`base_color`、自发光、金属度/粗糙度和遮蔽贴图均采用隐式 mip 采样；`gbuffer_write.wgsl` 里的法线贴图位于 `discard` 之后，改用 `textureSampleGrad(..., dpdx(uv), dpdy(uv))` 显式传入导数，解决了早期锁定 mip 0 时路面掠射角出现白点噪点的问题。
- **尚未提供逐物体或逐材质的“不投射阴影”开关**：Unity 的 `Cast Shadows` 和 UE 的逐图元投影开关能在资产层精细裁剪阴影成本，目前项目仅通过级联档位与小投射体剔除来控制。
- **半透明物体不投射阴影**：`BLEND` 族材质不写入阴影深度图，但会在前向着色时接收方向光阴影。

## 来源与涉及源码

- 材质分类与记录布局：`ash_renderer/src/render/resident/tables/instance_records.rs`（由 `instance_table.rs` 重导出）
- GPU 共享 alpha 判定：`ash_renderer/shaders/common/instance.wgsl`
- G-buffer 裁切与导数处理：`ash_renderer/shaders/scene/gbuffer/gbuffer_write.wgsl`
- 阴影双管线、命令组装与级联档位：`ash_renderer/src/render/passes/shadow/passes/depth_pass.rs`、`ash_renderer/src/render/passes/shadow/passes/cull_build.rs`、`ash_renderer/src/render/passes/shadow/resources/buffers.rs`、`ash_renderer/src/render/passes/shadow/config/quality.rs`、`ash_renderer/shaders/scene/shadow/shadow_build.wgsl`、`ash_renderer/shaders/scene/shadow/shadow_write_mask.wgsl`
- 资产批量修复工具：`tools/fix_gltf_alpha.py`
- 相关提交：`cc25cb005`（补齐 MASK 裁切）、`0094b1c0f`（拆分阴影双管线）、`54c65b34d`（base color 隐式 mip 采样）
- [Unity URP ShadowCasterPass.hlsl](https://github.com/Unity-Technologies/Graphics/blob/master/Packages/com.unity.render-pipelines.universal/Shaders/ShadowCasterPass.hlsl)：阴影深度写入在 `_ALPHATEST_ON` 变体下执行 `AlphaDiscard`。
- [Unreal Engine Virtual Shadow Maps](https://dev.epicgames.com/documentation/en-us/unreal-engine/virtual-shadow-maps-in-unreal-engine)：阴影页按屏幕可见需求分配并跨帧缓存。

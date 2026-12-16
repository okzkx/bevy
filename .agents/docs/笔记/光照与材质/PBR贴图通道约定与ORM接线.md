# PBR 贴图通道约定与 ORM 接线

在检查 Emerald 场景时，公交车窗和大楼幕墙看起来“既不透明、又没有镜面反光”。顺着资产一路排查下去，才发现这其实是两件彼此独立的事：**玻璃不透明本来就是原始资产的设计**；真正出问题的是 **`metallicRoughnessTexture` 从头到尾就没接上**——220 个材质的粗糙度全都退化成同一个常数，金属度要么被直接清零、要么只靠材质名粗暴写成 `1.0`，原本装着粗糙度和金属度的那张贴图则被错误地挂进了 `KHR_materials_specular`。

**同一张 RGB 贴图，在 NVIDIA ORCA 源资产里采用的是 ORM 通道打包（R = 环境遮蔽、G = 粗糙度、B = 金属度）；转换成 glTF 时必须接到 `metallicRoughnessTexture` 槽位，同时把 `metallicFactor` 和 `roughnessFactor` 设为 `1.0`，挂到其他扩展槽位等于完全没生效。**

## 同一张贴图，为什么有两种容易误导的叫法

NVIDIA ORCA 发布的 Emerald Square 和 Bistro 源资产包含 FBX 模型、DDS 贴图和 Falcor 的 `.pyscene` 场景文件。源资产目录的 `assets/external/orca/*/README.txt` 里明确写着贴图通道的真实含义：

| 颜色通道 | ORCA 源资产含义 | 对应的 glTF 标准槽位 |
|---|---|---|
| R | Occlusion（环境光遮蔽，简称 AO） | `occlusionTexture`（本批资产不接，原因见下文） |
| G | Roughness（粗糙度） | `metallicRoughnessTexture.g` |
| B | Metallic（金属度） | `metallicRoughnessTexture.b` |
| A | 未使用 | 未使用 |

至于 `BaseColor` 贴图，它的 RGB 是基础反照率，Alpha 是不透明度；这批街区资产绝大多数贴图的 Alpha 都是 `255`（全不透明）。

真正坑人的地方在文件命名：源资产把这张 ORM 贴图命名为 **`*_Specular`**。很多人看到 Specular 就会下意识以为它存的是高光颜色（$F_0$），其实它存的是三路标量材质参数。glTF 2.0 规范里没有专门的“三合一 ORM 槽”，只能把同一张图片分别引用两次：`metallicRoughnessTexture` 读它的 G 和 B 通道，`occlusionTexture` 读它的 R 通道。把同一张 PNG 同时挂在两个槽位上完全合规，标准示例模型（例如 `assets/models/FlightHelmet/FlightHelmet.gltf` 里的 `_OcclusionRoughMetal.png`）就是这么做的。

## 转换链是在哪一步把接线弄断的

这批 glTF 不是从网上直接下载的，而是本地通过 Blender 命令行工具（`Khronos glTF Blender I/O v5.2.41`）从 FBX 转出来的。问题正好断在 FBX 到 glTF 的材质翻译环节：

- **粗糙度全部塌缩成一个常数**：Blender 的 FBX 导入器会用公式 $\text{roughness} = 1 - \frac{\sqrt{\text{Shininess}}}{10}$ 把旧式高光指数折算成粗糙度。源 FBX 里默认的 `Shininess = 20`，算出来恰好是 `0.5527864045`——这和导出的 glTF 里 220 个材质千篇一律的 `roughnessFactor: 0.5527864098548889` 逐位吻合，直接证明贴图根本没进粗糙度通道。
- **金属度丢失**：FBX 格式本身不靠谱地携带金属度信息，早期转换脚本只能按材质名里是否包含 `metal` 粗暴写成 `0` 或 `1` 填进 `metallicFactor`。一旦贴图没接上，这个 `0` 就成了最终金属度。
- **ORM 贴图被挂错槽**：FBX 导入器看到贴图叫 Specular，就把它连到了 Blender Principled BSDF 节点的 Specular 输入上；导出成 glTF 时，插件顺理成章把它写进了 `KHR_materials_specular.specularTexture`。整条转换链自始至终没把这张贴图连到 `metallicRoughnessTexture`。

修复前统计了四份导出的场景资产，四份文件得了完全相同的毛病：

| 场景文件 | 材质总数 | 已接 MR 贴图数 | 错挂到 `specularTexture` 数 | 触发的扩展 |
|---|---|---|---|---|
| `EmeraldSquare_Day` | 220 | 0 | 220 | `KHR_materials_specular` |
| `EmeraldSquare_Dusk` | 222 | 0 | 216 | `KHR_materials_specular` |
| `BistroExterior` | 132 | 0 | 131 | `KHR_materials_specular` |
| `BistroInterior_Wine` | 74 | 0 | 67 | `KHR_materials_specular` |

表里差出来的极少数材质（水、冰、酒、自发光窗户等）只有 `specularColorFactor: [2, 2, 2]` 标量因子，本身没有配套的 ORM 贴图，修复时应当保持原样不动。

## 挂错槽位带来了什么后果

- **在 `ash_renderer` 里的表现**：引擎目前不解析 `KHR_materials_specular` 扩展，加载后这些材质记录里的 `tex_metallic_roughness` 都是“无贴图”哨兵值 `NO_TEXTURE`。结果所有表面粗糙度全卡在 `0.5528`，金属度基本为 `0`，玻璃原本 `G = 0`（镜面级光滑）的质感彻底消失。
- **在支持该扩展的标准查看器里的表现**：标准查看器会把 `KHR_materials_specular.specularTexture` 的 RGB 当成镜面反射颜色（$F_0$）来用。偏偏这批图的 R 通道全是 `0`，会导致高光明显偏青偏色；而 A 通道全是 `255`（对应中性乘子 `1.0`），所以删掉这个误挂的扩展没有任何视觉损失。
- **为什么有些物体看起来变化不大**：比如公交车体 `Bus_Body` 的贴图里 `G = 150`（归一化约 `0.588`），跟错误的常数 `0.5528` 很接近，肉眼几乎看不出区别；真正反差巨大的是 `G ≈ 0` 的玻璃幕墙和 `G ≈ 0.96` 的粗糙遮阳篷。

## 为什么玻璃修完以后依然是不透明的

这件事必须单独讲清，因为排查到这里时，最容易犯的错误就是“顺手给玻璃改成 `BLEND` 半透明”。四条独立证据都指向同一个结论——**这批玻璃在源资产里本来就是不透明的**：

1. **贴图 alpha 分布**：逐张扫描 BaseColor PNG 的 alpha 通道后，Emerald Day 共 131 张贴图里只有 34 张含非 `255` 像素，全都是树叶和花瓣卡片；Bistro Exterior 只有 12 张（6 张植被加招牌字、窗帘、脏玻璃遮罩和瓶贴）；Bistro Interior 只有 8 张（灯罩、桌布、植物和餐盘细节）。公交车窗和大楼玻璃的贴图 alpha 全是 `255`。
2. **源 FBX 属性**：FBX 材质的 `Opacity` 字段明确为 `1.0`。
3. **Falcor 渲染器语义**：ORCA 源场景面向的 Falcor 4.0 只有“贴图带 alpha 走 `AlphaModeMask`，否则走 `AlphaModeOpaque`”，并没有 glTF 那种 `BLEND` 透明玻璃通道。
4. **官方参考图**：NVIDIA 放出的 Emerald Square 官方参考渲染图里，车窗和楼窗同样是深色、反光但不透视内部的材质。

因此，先前在 [Alpha 裁切与 MASK 材质](Alpha裁切与MASK材质.md) 中把这批玻璃从错误的 `BLEND` 改回 `OPAQUE` 是完全正确的。玻璃真正缺失的不是透明度，而是 **`roughness = 0` 带来的清脆镜面反射**——这正好靠接回 ORM 贴图解决。

## ORM 自动修正的接线规则与两条禁区

仓库里的 `fix_gltf_orm.py` 脚本针对每个符合条件的材质只做三件事：

1. 把 `KHR_materials_specular.specularTexture` 原封不动（连同 `texCoord` 与纹理变换扩展）搬到 `pbrMetallicRoughness.metallicRoughnessTexture`；
2. 把 `metallicFactor` 和 `roughnessFactor` 全部置为 `1.0`，让最终数值完全由贴图决定；
3. 删除该材质上的 `KHR_materials_specular`；如果整份文件里再也没有任何材质使用该扩展，顺手把它从顶层 `extensionsUsed` 里移除（Emerald Day 就是这种情况）。

同时必须严守两条禁区：

- **绝对不要顺手接 `occlusionTexture`**：检查过三份场景的上百张 ORM 图，它们的 R 通道全都是 `0`（说明源资产没有烘焙 AO，直接填零占位）。如果接上 `occlusionTexture`，每个像素的 AO 都会变成 `0`；再加上 `ash_renderer/shaders/common/brdf.wgsl` 的 `surfaceShading` 目前会把材质 `occlusion` 直接乘在直射光上，画面会瞬间全黑。
- **不要改动没有 `specularTexture` 的材质**：那些只写着 `specularColorFactor` 的水、冰、酒和自发光窗户不依赖 ORM 贴图，保持原样即可。

对四份场景实跑后，一共修正了 **634** 个材质（`220 + 216 + 131 + 67`）。脚本满足幂等性，再次运行变更数量为 `0`。

## 工具目录与常用命令

转换与修复脚本集中放在 `ash_renderer/tools/fbx_to_gltf/`：

| 脚本 | 职责 |
|---|---|
| `fbx2gltf.py` | 宿主命令行入口：`convert` 负责调 Blender 转换并串联后处理，`fix-orm` 单独修复已有 glTF |
| `blender_convert.py` | 在 Blender 内部运行：导入 FBX、整理基础材质属性并导出 `GLTF_SEPARATE` |
| `fix_gltf_orm.py` | ORM 接线修复核心脚本，支持独立运行 |

```bash
# 只修复已经导出的 glTF（写盘前自动备份到 .temp/gltf_orm_backup/，可重复执行）
python ash_renderer/tools/fbx_to_gltf/fbx2gltf.py fix-orm \
    assets/emerald/emerald_square_day/EmeraldSquare_Day.gltf

# 从源 FBX 重新完整转换（需要 Blender 在 PATH 中或用 --blender 指定；自动串行执行 ORM 与 alpha 修复）
python ash_renderer/tools/fbx_to_gltf/fbx2gltf.py convert \
    assets/external/orca/EmeraldSquare_v4_1/EmeraldSquare_Day.fbx \
    assets/emerald/emerald_square_day/EmeraldSquare_Day.gltf
```

这批修正直接作用于已有 glTF，不依赖重新安装特定版本的 Blender；以后如果从 FBX 重新导出，直接走 `convert` 子命令即可把导出、ORM 接线和 alpha 语义检查一步跑完。

## 三层验证方式与实测结果

改完贴图接线后，从文件、运行期数据和实际画面三层分别核实：

- **JSON 结构检查**：四份文件的 `metallicRoughnessTexture` 数量与修正数完全一致，对应的 `metallicFactor` 和 `roughnessFactor` 均为 `1.0`，`occlusionTexture` 为 `0`，贴图 URI 全部指向 `*_Specular*.png`；Emerald Day 顶层的 `extensionsUsed` 已清空，其余三份只保留给仅含因子的材质。
- **运行期实例数据检查**：通过 BRP 接口 `ash_renderer/ring_census` 核对 Emerald Day，全部 `2479 / 2479` 个实例的材质记录均已带上 MR 贴图槽，`material_all_match` 全真、零不一致、零 Vulkan 校验报错。并且 ORM 贴图严格以**线性空间（non-sRGB）**加载：`ash_renderer/src/render/core/asset/image_spec.rs` 将其映射为 `R8G8B8A8_UNORM`，BCn 块压缩管线（`ash_renderer/src/driver/assets/bcn.rs`）中 `TextureRole::MetallicRoughness` 走 `BC7_UNORM_BLOCK` 硬件压缩，不会误做伽马解码。
- **画面验证**：切到引擎内置的 `roughness` 调试视图，路面、斑马线、车身和玻璃幕墙立刻呈现清晰丰富的灰度变化，不再是修复前一整片死板的 `0.55` 灰。刚完成这次修复时（步骤 9.2 的 IBL 尚未落地），正常光照下只能看到太阳直射高光的明暗变化；在天空盒 IBL 落地后，光滑玻璃幕墙和车漆就能直接映出天空环境反射。

## 边界与注意事项

- **材质 AO 依然未接**：这批 ORCA 贴图的 R 通道全为 `0`，没有可用的 AO 数据；此外，目前 `ash_renderer/shaders/common/brdf.wgsl` 仍把材质 `occlusion` 乘在直接光上（屏幕空间的 SSAO 与 SCGI 间接遮蔽则在 `gbuffer_composite.wgsl` 里单独作用于环境光），未来如果接入真实材质 AO 贴图，需要先统一“AO 仅作用于环境光”的物理语义。
- **ORM 贴图已全面启用 BC7 压缩**：`TextureRole::MetallicRoughness` 已通过纯 Rust 编码器压缩为 `BC7_UNORM_BLOCK`，Emerald 场景全部 333 张贴图均走压缩格式直载，显存占用从 `5331 MiB` 降到了 `3902 MiB`。
- **不要对 Bistro 盲跑 `fix_gltf_alpha.py`**：Bistro 两份文件此前做 alpha 预览时分别报出 19 处和 11 处候选，其中 `Paris_Table_cloth_01` 是一个典型的误判案例——它的贴图 alpha 全为 `0`，但材质模式本来就是 `OPAQUE`（alpha 被忽略），如果机械改成 `MASK`，整块桌布会直接消失。
- **Sponza 不受这套转换问题影响**：Sponza 的 glTF 本身就遵循标准 ORM 接线（同一张贴图正确挂在 MR 和 occlusion 上），本文规则只适用于 ORCA 系 FBX 转换出来的资产。

## 来源与涉及源码

- ORCA 源资产通道说明：`assets/external/orca/EmeraldSquare_v4_1/README.txt`、`assets/external/orca/Bistro_v5_2/README.txt`
- glTF 材质通道采样语义：`ash_renderer/shaders/common/mesh.wgsl`（`sample_surface` 中 `mr.g` 为粗糙度、`mr.b` 为金属度、`tex_occlusion.r` 为遮蔽）、`ash_renderer/shaders/common/brdf.wgsl`（`surfaceShading` 中 `occlusion` 乘在直接光末尾）
- 贴图线性格式与 BC7 压缩角色：`ash_renderer/src/render/core/asset/image_spec.rs`、`ash_renderer/src/driver/assets/bcn.rs`
- 资产转换与 ORM 修复工具：`ash_renderer/tools/fbx_to_gltf/`
- [glTF 2.0 `KHR_materials_specular` 扩展规范](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_materials_specular)：定义的是 RGB 镜面颜色与 A 强度，而非 ORM 通道。
- [NVIDIA ORCA / Emerald Square](https://developer.nvidia.com/orca)：源资产与官方参考渲染图。

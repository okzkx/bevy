# 施工计划：Light 代码优化（11.5）

**状态：✅ 收官（2026-12-04）**——判定线①～⑥ 全过；⑦（运行期渲染零变化）无运行实例未测，已记录。任务面板见 [段 README](README.md)，施工记录见 [11.5.1](11.5.1-口径与引用点.md)～[11.5.5](11.5.5-判定线核销.md) 与[功能流程导读](功能流程导读：光源从录入到上屏.md)。

把光源代码从"一个只占 b1 的存储类 + 一张 cluster 表 + 三个各自持有它的帧侧单元"收敛成"一张光源表自持全部字段，帧侧只有一份录入入口"——`LightStore` 合成进 `LightClusterTable` 当私有字段，`ring_buffer` 外露句柄消除，BRP 与 GI 侧改走转发方法；不改 WGSL、光照记录布局与渲染结果。本段为 11.3 计划 §6-D0 预留的"另立段"给出正式编号，不改类型名以外的任何对外契约语义。

---

## 1. 背景与已核实事实

### 1.1 用户口径

用户原话：「立案 Light 代码优化到 11.5」。此前讨论结论：`LightStore` 合成进 `LightClusterTable` **合理，但只合并不够**——真正的收益在"把 b1 缓冲的托管权收回表内"，否则只是挪位置。

### 1.2 为什么"合成"在规则上是被要求的

`ash_renderer/src/render/core/binding/table.rs` 定义的 `Table` 是"**一个描述符集里那组 binding 的整体**"，并明确"只占别人集里一个 binding 的类型**不算表**"。`resident/tables/mod.rs:8-9` 据此写死：`LightStore` 只挂 `light_clusters` 的 b1，**它是那张表的一个字段，应合成进表的内部**。`passes/lighting/cluster.rs:238-239` 的注释也自陈同一结论。也就是说，本段是回填一条已写进模块文档的规则，不是新主张。

### 1.3 现状实测（2026-12-04，按现役 checkout）

| 文件 | 行数 | 现状 |
|---|---|---|
| `render/resident/tables/light_store.rs` | 357 | `LightStore`（`FrameRings` + `LightLedger`，6 个测试）＋ `LightRecord`、`LIGHT_*` 常量、`LightLedger` |
| `render/passes/lighting/cluster.rs` | 518 | `LightClusterTable`（自持 b0/b2/b3，b1 句柄由**外部传入**）＋ `cluster_reference` + `pack_cluster_uniforms` |
| `remote/features/cluster.rs` | 341 | `light_spawn` / `light_update` / `light_remove` / `light_stats` 全部 `ResMut<LightStore>`；`cluster_census` 另取 `Res<LightStore>` |
| `driver/host/frame/cluster.rs` | 58 | `ClusterInput { clusters: ResMut<LightClusterTable>, lights: ResMut<LightStore> }` 两个 `ResMut` |
| `driver/host/frame/resize_gate.rs` | 125 | `:105` `cluster.lights.ring_buffer(s)` 在外部取 b1 句柄再传回 `rebuild` |
| `driver/host/frame/gi.rs` | — | `prepare_gi(..., lights: &LightStore)`；`:112-116` 逐槽读镜像拼 GI 紧凑表 |

调用链证据（`git grep`，2026-12-04）：

- **b1 句柄外露**：`driver/host/init.rs:146-149` 把 `light_store.ring_buffer(s)` 收集成 `light_ring_buffers` 传给 `LightClusterTable::new`；`resize_gate.rs:105` 同上再传一次给 `rebuild`。这两处是本段要消除的泄漏点。
- **两个 `Resource` 并存**：`init.rs:278` 与 `:404` 分别把 `light_store` 与 `light_cluster_table` 塞进 ECS。
- **GI 侧只读**：`gi.rs:112-116` 用 `active_slots()` + `record()` 拼 `Vec<LightRecord>`，经 `SurfaceCacheTable::write_gi_lights` 写 `gi_lights`（WGSL `estimation.wgsl:48`、`light_sampling.wgsl:28` 都声明 `array<LightRecord>`）。
- **`LightRecord` 的另外两个消费者**：`surface_cache.rs:37`（import）与 `:97-109`（`GI_LIGHT_CAPACITY` 与 `LIGHT_STORE_CAPACITY` 相等的编译期断言 + 64B 步长断言）；WGSL 侧三个文件声明 `array<LightRecord>`（`cluster_build.wgsl:20`、`gbuffer_composite.wgsl:35`、`transparent_forward.wgsl:26`）。
- **方向光不上 GPU 存储**：`driver/host/frame/lighting.rs` 的 `FrameLight::gather` 只取第一盏 `DirectionalLight` 写帧 UBO，**与本段完全正交**，不碰。

### 1.4 它不属于 11.4 的原因

11.4 的口径是"只改文件居住位置 + 可见性，不改字段与方法体"。本段要往 `LightClusterTable` 里**加字段**、删 `LightClusterTable::new`/`rebuild` 的 `light_buffers` 形参、改写 `resize_gate`、改 BRP 系统签名，是**结构合并**而非搬迁，故独立成段。

---

## 2. 范围与边界

**范围（做）**

1. **`LightStore` 成为 `LightClusterTable` 的私有字段**：`cluster.rs` 增 `lights: LightStore`；`create_resources` 内部取 `self.lights.ring_buffer(slot)` 填 b1，`LightClusterTable::new` 与 `rebuild` 删除 `light_buffers: &[vk::Buffer]` 形参。
2. **`LightStore::ring_buffer` 收窄为 `pub(in crate::render::passes::lighting)` 或直接删**（若合并后无外部调用；按开工时定，见 §6-D3）。
3. **`LightClusterTable` 转发方法**（命名按 §6-D2 已定）：`spawn_light` / `update_light` / `remove_light` / `light_record` / `light_count` / `active_light_slots` / `write_light_dirty` / `light_dirty_count` / `light_dirty_writes_total`。转发方法体只是 `self.lights.xxx(...)`，不加新逻辑，便于 BRP 与 GI 侧不必知道内部字段名。
4. **帧侧只有一份录入入口**：`ClusterInput` 收敛成 `{ clusters: ResMut<LightClusterTable>, build_pass }`，`write_slot` 内 `self.clusters.write_light_dirty(slot)`；`FrameInput` 里 `lights: LightQuery`（方向光查询）**保留不动**。
5. **GI 侧改走转发**：`prepare_gi` 形参 `lights: &LightStore` → `lights: &LightClusterTable`（或直接传 `&cluster` 的只读视图），调用点 `frame.rs:289` 相应调整。
6. **BRP 改签名**：`light_spawn` / `light_update` / `light_remove` / `light_stats` 的 `ResMut<LightStore>` / `Res<LightStore>` → `LightClusterTable`，方法名与 JSON 字段**逐字不变**；`cluster_census` 里的 `res::<LightStore>(world)` 顺带合并成 `res::<LightClusterTable>(world)`。
7. **`render/mod.rs:221-222` 重出口**：删 `LightStore`（若确认外部零引用），保留 `LightRecord` / `LIGHT_FLAG_SHADOW` / `LIGHT_TYPE_POINT`。

**边界（不做）**

- **不改** `LightRecord` 的字段、64B 打包布局、`LIGHT_*` 常量值，以及三个 WGSL 里 `array<LightRecord>` 的声明——这就是判定线里的"数据布局逐字节不变"。
- **不给方向光上分簇**：`FrameLight::gather`、`frame.wgsl` 的 `dir_to_light` / `light_color` 不动；多方向光支持仍是欠账，不在本段。
- **不改** `LightLedger` 的脏行账算法（两帧槽写满才出账、回收即复用）；只换宿主，不换策略。
- **不改** BRP 方法名、参数语义、返回 JSON 字段名（`ash_renderer/light_spawn` 等仍是原名）。
- **不做** spot 灯实现（`LIGHT_TYPE_SPOT` 保持 `expect(dead_code)` 预留）。
- **不接管** `SurfaceCacheTable`（`gi_lights` 紧凑表仍由 GI 自己持有，本段只把它的**输入**从 `&LightStore` 换成 `&LightClusterTable`）。
- **不移动** `light_store.rs` 到 `passes/lighting/`（那是文件归属问题，见 §6-D1）。

---

## 3. 任务拆解

### 11.5.1 口径定稿、引用点复扫与基线

1. 定死 §6-D1（`light_store.rs` 拆出 `light_record.rs`）与 §6-D2（转发方法命名）的落地清单、§6-D3（`ring_buffer` 删还是收窄）；§6-D1、D2 已由用户于 2026-12-04 拍板，本步只把它们落成逐项清单。
2. **`light_store.rs` 拆出 `light_record.rs`**（D1 已定）：`LightRecord`、`LIGHT_STORE_CAPACITY`、`LIGHT_RECORD_SIZE`、`LIGHT_TYPE_POINT`、`LIGHT_TYPE_SPOT`、`LIGHT_FLAG_SHADOW`、`LIGHT_TYPE_SHIFT` 整体搬入；`light_store.rs` 保留 `LightStore` + `LightLedger`，用 `use super::light_record::…` 取回。`surface_cache.rs` 的 `light_store::{LightRecord, LIGHT_RECORD_SIZE}` 引用改指 `light_record`。
3. **模块说明同步**：`light_record.rs` 首行写清“光源记录契约：Rust 与三个 WGSL 的 `array<LightRecord>` 共同对齐 64B 步长”；`light_store.rs` 首行删去“**它不是 `Table`**”那段的重复陈述，改为一句“`LightClusterTable` 的 b1 缓冲与槽位/脏行账，只在本模块与表内可见”。
4. 确认 11.4 已落地（`resident/tables` 只剩 bindless / frame_uniform / GI 搬到 `passes/gi`、`registry` 就位）与 11.3 的现状——若任一段尚未开工，按 §6-D5 的顺序评估。
5. 记录基线：`cargo test -p ash_renderer --lib` 通过数与测试名清单；`cargo clippy -p ash_renderer --all-targets` 告警数；`git grep` 四组引用点（`LightStore`、`light_store::`、`ring_buffer(`、`ResMut<LightStore>`）的施工前结果；BRP 基线 JSON（`light_stats`、`cluster_census`）。

### 11.5.2 合并进 `LightClusterTable`（字段 + 内部建 b1）

- `cluster.rs` 增字段 `lights: LightStore`，`create_resources` 改成 `&self` 或把 `lights` 形参换掉，b1 句柄在内部取。
- `LightClusterTable::new(ctx, extent)` 与 `rebuild(&mut self, ctx, extent)` 删 `light_buffers` 形参。
- 构造顺序写进注释：`LightStore` 先建（buffer 与尺寸无关），cluster 表后建、resize 时随网格重建而 `lights` **不动**。
- 新增 `Drop` 顺序核对：`lights` 是 `FrameRings`，随 `LightClusterTable` 的 `Drop` 释放在字段顺序末尾；确认不早于描述符池销毁（池只存句柄，不持所有权，无 UB 风险，但要在记录里写清楚）。

### 11.5.3 转发方法与帧侧收口

- 在 `LightClusterTable` 上加 §2 第 3 条的转发方法。
- `ClusterInput` 从两个 `ResMut` 收成一个；`write_slot` 改调 `self.clusters.write_light_dirty(slot)`。
- `resize_gate.rs:103-106` 改成 `cluster.clusters.rebuild(ctx, extent)`，删掉 `cluster.lights` 访问。
- `init.rs:128` / `:146-149` / `:278` / `:404`：`LightStore::new` 不再单独出现，`light_store` 变量与 `light_ring_buffers` 一并删除。

### 11.5.4 GI 与 BRP 侧改走转发

- `prepare_gi` 形参类型换掉，`gi.rs:112-116` 改调 `lights.active_light_slots()` / `lights.light_record(slot)`（方法体不变）。
- `frame.rs:289` 传参从 `&cluster.lights` 改为 `&cluster.clusters`（或按 §6-D4 的词法选择）。
- `remote/features/cluster.rs` 四个系统改签名 + 方法名映射；`cluster_census` 合并两次 `res::<>` 查询成一次。
- `render/mod.rs` 重出口裁剪；`git grep LightStore` 复扫，确认零外部引用（或只在 `render` 内部）。

### 11.5.5 判定线核销与状态同步

- 逐条核销 §4，写 `11.5.5-判定线核销.md`。
- 同步三处状态（计划头 / 段 README / 路线图）与归档 §步骤 11。

---

## 4. 判定线草案

1. `cargo check -p ash_renderer --all-targets` 通过（零 error）；`cargo test -p ash_renderer --lib` 全过，其中 `light_store` 的 6 个测试逐名仍在且全过（搬迁后的路径可以变，测试名与断言内容不变）。
2. `cargo clippy -p ash_renderer --all-targets` 零新增 warning（基线一并记录）。
3. **数据布局逐字节不变**：`LightRecord::pack()` 的 64B 打包测试全过；`GI_LIGHT_CAPACITY == LIGHT_STORE_CAPACITY` 与 64B 步长两条编译期断言仍在；`git diff` 里三个 WGSL 文件与 `surface_cache.rs` 的记录布局代码 **零改动**。
4. **b1 托管权内收**：`git grep "ring_buffer("` 在 `driver/`、`remote/` 下零命中；`LightClusterTable::new` / `rebuild` 签名里不再有 `&[vk::Buffer]`；`init.rs` 里不再出现 `light_ring_buffers`。
5. **ECS 单一资源**：`git grep "LightStore"` 在 `driver/`、`remote/`、`render/mod.rs` 下零命中（`render` 内部实现文件除外）；`init.rs` 只注册一个资源。
6. **BRP 契约不变**：`ash_renderer/light_spawn` / `light_update` / `light_remove` / `light_stats` / `cluster_census` 的方法名、参数键、返回 JSON 字段名逐条比对标基线；运行期读一组 `light_spawn → light_stats → cluster_census` 的 JSON，与施工前基线结构一致（数值可因 spawn 而不同，结构必须相同）。
7. **零渲染行为变化**：不改 WGSL、不改帧 UBO、不改 cluster 求交公式；`cluster_census` 的 `match` 仍为 `true`（有灯场景）。本段改动若能在运行实例上验证（见《[测试规范与方式](../../../../rules/测试规范与方式.md)》三级：Remote 首选），按 Remote 读数核对；不能在运行实例上验证时如实说明未测与原因。

---

## 5. 测试方案

- 编译与静态检查：判定线 1～2（每小步一次）。
- 结构性核对：判定线 3～5（`git grep` 五组 + `git diff` 逐文件 + `git status` 文件范围）。
- 契约核对：判定线 6（BRP JSON 对照），Remote 运行实例可用时优先；不可用时以"签名与瘦函数体对照基线"作替代，并在记录里标明替代。
- 语义核对：判定线 7（`cluster_census` 的 CPU 参照 `cluster_reference` 与 GPU 计数仍吻合；它不依赖 `LightStore` 类型，只依赖 `&[LightRecord]`，正好不受本段影响——若这里出现 mismatch，说明合并动到了不该动的地方）。
- 质量抽验：主 Agent 读 `cluster.rs` 的三段（字段 / `create_resources` / 转发方法）与 `remote/features/cluster.rs` 的四处签名，核对"转发方法不含新逻辑"。

---

## 6. 待决与已定

已定：

- 规则正本 = `Table` 定义（`render/core/binding/table.rs`）与《[代码生成规范](../../../../rules/代码生成规范.md)》§2.1，不另立规则。
- 合并的实质是“**b1 托管权内收**”，不是类型改名（§1.2）。
- 方向光链路（`lighting.rs`、帧 UBO）不碰（§2 边界）。
- **D1 `light_store.rs` 的居住位置（2026-12-04 用户拍板）**：留在表目录当字段文件，并把 `LightRecord` + `LIGHT_*` 常量拆到同目录 `light_record.rs`。理由：`LightRecord` 被 `passes/gi` 消费、又被三个 WGSL 声明 `array<LightRecord>`，它是“跨 pass 的光源记录契约”而非 `LightStore` 的私产；单独成文件后 `gi → lighting::light_record` 只依赖契约、不依赖存储实现，也不与 11.3 的“一类型一文件”冲突。`LightStore` + `LightLedger` 留在 `light_store.rs`。
- **D2 转发方法命名（2026-12-04 用户拍板）**：用带 `light` 前缀的 `spawn_light` / `update_light` / `remove_light` / `light_record` / `light_count` / `active_light_slots` / `write_light_dirty` / `light_dirty_count` / `light_dirty_writes_total`。理由：`LightClusterTable::spawn()` 会被误读成“造一个 cluster”，前缀体积小且读得顺（与 `write_gi_lights` 同一习惯）。

待决（开工时钉明）：

- **D3 `ring_buffer` 的去留**：合并后若 `git grep` 零外部命中则**删除**（首选）；若有残留（如测试），收窄为 `pub(in crate::render::passes::lighting)`。
- **D3 `ring_buffer` 的去留**：合并后若 `git grep` 零外部命中则**删除**（首选）；若有残留（如测试），收窄为 `pub(in crate::render::passes::lighting)`。
- **D4 `prepare_gi` 的形参表达**：`&LightClusterTable`（首选，传引用最少）vs `&LightStore` 保持（则 GI 侧要能访问私有字段，不成立）vs 抽一个只读视图 trait（过重，不推荐）。
- **D5 与 11.3 / 11.4 的时序**：本段必须在 **11.4 之后**（`resident/tables` 归位与 `passes/lighting` 的既有形态是前提）；与 11.3 的关系是双向的——11.3 的 B 片会拆 `render/resident/**` 与 `render/passes/**` 的多类型文件，本段会改 `cluster.rs` 与 `light_store.rs` 的类型结构。倾向**11.2 → 11.4 → 11.3 → 11.5**（11.5 最后做，拿到 11.3 拆完的一类型一文件形态，合并时只需新增文件而不必同时做拆分）；若用户希望先把光源结构理顺，也可 11.4 → 11.5 → 11.3，届时 11.3 的 B 片按合并后的形态重新出候选清单。
- **D6 `LIGHT_STORE_CAPACITY` / `GI_LIGHT_CAPACITY` 的归属**：D1 已定把 `LIGHT_STORE_CAPACITY` 随 `LightRecord` 放 `light_record.rs`；剩余只有一项——GI 的 `GI_LIGHT_CAPACITY` 是留在 `passes/gi` 还是也放 `light_record.rs`。倾向**留 `passes/gi`**：它是 GI 紧凑表的容量，不是光源上限；两常量相等的断言留在 GI 侧即可（现在就在 `surface_cache.rs`）。
- **D7 `LightClusterTable` 的 `Drop` 注释**：现有 `Drop` 只释布局与池；合并后要写清“`lights` 的 `FrameRings` 随字段 Drop 释放，池不持所有权”，避免后来者误以为需要手动释放。

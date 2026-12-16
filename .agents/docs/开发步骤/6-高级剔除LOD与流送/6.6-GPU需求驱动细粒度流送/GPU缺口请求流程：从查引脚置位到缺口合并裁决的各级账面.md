# GPU 缺口请求流程：让 GPU 上报缺档，CPU 合并裁决补货

在 6.5 建立了低保真常驻保底之后，画面已经不会因为预算紧张而出现空洞，但还有一个偏差没消掉：CPU 只靠屏幕公式大致估算物体需要哪一档，并不清楚 GPU 经过遮挡测试和迟滞防抖之后真正选中了哪一档。步骤 6.6 打通了最后一条反馈通路——让 GPU 直接把自己“选了但显存里没有”的稀疏缺口写进缓冲区，由 CPU 跨帧无阻塞地读回来合并裁决。本文走读这条反馈闭环的完整流程；背景与边界见[6.4 CPU/GPU 交互篇](../6.4-细粒度流送/粗细粒度流送的CPU与GPU交互：现状与稀疏请求.md)，十项压测验收见[施工记录](6.6.1-6.6.6-GPU缺口请求施工记录：缺口标记环、快照采样与CPU合并裁决.md)。

**核心判断：GPU 缺口请求只上报“选中但未驻留”的稀疏差集，不阻塞当帧绘制，也不需要确认重传协议——CPU 在帧首无阻塞读取两帧前的缺口快照，与自身预测合并后依然由 CPU 统一决定上传与淘汰，高模到货后下一帧缺口自然归零。**

## 一、一条缺口信号如何从产生走到自愈

整个缺口请求闭环不需要额外的原子操作，也不新增 CPU 等待点，数据按如下路径流转：

```text
视锥剔除计算（cull.wgsl，覆盖全部活跃实例槽）
  └─ gap_marks[slot] = 0                          ← 每帧先把全部槽位清零
命令组装计算（build_indirect.wgsl，覆盖在场可绘行）
  └─ 查 b7 变体表：选中档条目 index_count == 0 ?
       └─ 是 → gap_marks[slot] = 1u << selected   ← 记下缺哪一档（保底绘制照常进行）
新帧开始（draw_frame，帧槽栅栏通过之后）
  └─ sample_gaps：把本帧槽缺口环拷进 GapSnapshot    ← 读的是两帧前 GPU 写完的输出，零阻塞
驻留管理器（residency_tick，Last 阶段）
  ├─ 遍历缺口快照：槽号 → 实例登记表反查实体行 → 反查 LOD 组与基准身份（自然去重归并）
  ├─ 逐档复核显存驻留（这两帧延迟里可能已经补齐）→ 确认仍缺失才提请求
  ├─ 缺口补货请求：豁免距离半径限制，但仍遵守冷却期 → 把引用行重新标脏
  └─ 最终需求位图 = CPU 预测 ∪ GPU 缺口 → 写入 LodDemand（仍由 CPU 统一裁决）
同帧上传（flush_uploads）
  └─ 按合并后的 LodDemand 过滤上传 → 缺失高模进显存并刷新 b7 变体表
下一帧绘制
  └─ b7 表哨兵变成有效区间 → GPU 自然选到高模 → gap_marks 写回 0（缺口自动清零）
```

整套机制里没有“发送请求 → 等待回复 → 丢包重发”的复杂协议：只要某档还缺着，下一帧 GPU 照常在绘制保底低模的同时再写一次位图；一旦高模传进显存，下帧 GPU 看到有效条目，位图自动变回 0。

## 二、核心文件与职责分工

6.6 最初把快照采样写在 `driver/host/frame/gaps.rs`、把策略写在 `residency.rs`；后续代码整理后，当前仓库中对应的真实文件如下：

| 核心组件 | 现行文件路径 | 职责 |
| --- | --- | --- |
| 缺口标记环（`b9`） | [render/resident/tables/instance_table.rs](../../../../../ash_renderer/src/render/resident/tables/instance_table.rs) | 双帧槽 CPU 可见缓冲区，每个实例槽占一个 `u32` 位图，供计算着色器写、帧首读 |
| 缺口清零 | [shaders/gpu_driven/cull.wgsl](../../../../../ash_renderer/shaders/gpu_driven/cull.wgsl) | 视锥剔除阶段覆盖全部活跃槽位，把 `gap_marks[slot]` 统一清零 |
| 缺口标记 | [shaders/gpu_driven/build_indirect.wgsl](../../../../../ash_renderer/shaders/gpu_driven/build_indirect.wgsl) | 发现选中档在 `b7` 里为 0（未驻留）时写入 `1u << selected`，同时照常回退绘制 |
| 帧首无阻塞采样 | [driver/streaming.rs](../../../../../ash_renderer/src/driver/streaming.rs) | `sample_gaps` 在帧槽栅栏保护下复用临时缓冲读取缺口环写入 `GapSnapshot`（若本帧未跑视锥剔除，读完后再由 CPU 补零） |
| 快照与位图解析 | [residency/lod_demand.rs](../../../../../ash_renderer/src/scene/mechanism/assets/residency/lod_demand.rs) | `GapSnapshot` 资源与纯函数 `gap_asset_ids()`（把位图展开成对应档位资产 ID，越界位自动忽略） |
| 三态运行开关 | [residency/residency_settings.rs](../../../../../ash_renderer/src/scene/mechanism/assets/residency/residency_settings.rs) | `GapMode`：`Off`（只靠 CPU 预测）/ `GpuOnly`（仅靠 GPU 缺口补高模）/ `Merged`（双源取并集） |
| 合并裁决点 | [residency/planner.rs](../../../../../ash_renderer/src/scene/mechanism/assets/residency/planner.rs) | `residency_tick` 消费快照、反查去重、复核驻留，并把合并后的需求位图同时用于上传与淘汰 |
| BRP 调试与压测 | [remote/features/gap.rs](../../../../../ash_renderer/src/remote/features/gap.rs)、[tools/scene_gap.py](../../../../../tools/scene_gap.py) | 提供 `gap_stats` / `gap_census` / `gap_set` 三接口及十项一键压测脚本 |

## 三、跟着压测场景走一遍五种模式与状态（`scene_gap.py`）

1. **`Off` 基线模式**
   GPU 侧照常每帧清零和标记缺口环（不给着色器加开关分支），只是 CPU 侧 `residency_tick` 不消费这份快照，行为完全等同于 6.5 的纯 CPU 预测模式。
2. **`GpuOnly` 纯缺口驱动模式**
   关闭 CPU 自身的期望档预测请求。当预算把 0 档高模淘汰掉后，GPU 发现选中的 0 档在 `b7` 里是 0，立即标记缺口 → 帧首采样 → CPU 反查去重并标脏 → `LodDemand` 放行 → 同帧上传补齐 → 下一帧 `b7` 生效，GPU 自动切回高模且缺口归零。压测里清晰记录了整条“缺口上报（`rows_total = 72`）→ 显存占用回升 → 缺口自动清零”的自愈过程。
3. **`Merged` 双源合并模式**
   同时采纳 CPU 预测和 GPU 缺口两路信号取并集。高模升级时机能直接吃到 GPU 经过迟滞和遮挡后的真实一手结果，同时预算上限、冷却期和淘汰顺序依然牢牢掌握在 CPU 手里。
4. **中途关闭消费再重新开启**
   在 `Off` 期间，CPU 暂停消费快照（`rows_last = 0`），而 GPU 并不会“以为自己报过就不再报”，而是每帧继续如实重写缺口位图。一旦重新切回开启，缺口立刻再次被采集并触发补货，验证了“丢失或延迟缺口信号只会推迟清晰度升级，绝不影响画面连续绘制”。
5. **全常驻负例（预算为 0）**
   当所有档位都在显存里时，选中档全员命中有效区间，缺口环恒为 0，不会产生任何多余的请求或上传。

## 四、异常与稳态下的安全边界

- **陈旧缺口与槽位回收**：快照读的是两帧前的旧输出，如果在这两帧里某个实体刚好被删除、槽位被清理，CPU 通过槽号反查实体行时会失败，系统直接计数丢弃（记入 `gap_stale_total`），绝不越界访问。在极小概率的槽位刚复用窗口（与延迟释放队列的 2 帧窗口对齐），就算偶发多触发一次请求，也会被冷却期和幂等上传自然吸收，不会产生错误画面。
- **超出请求半径的缺口**：因为 GPU 已经实际选中了该档位，缺口请求特意豁免了距离半径限制；但如果总显存预算实在装不下，后续的预算淘汰循环依然会按规则回收高模并如实上报 `over_budget`，下一帧再由缺口机制按需重报。
- **稳态性能与零阻塞**：全常驻稳态下缺口环全 0，CPU 零扫描零上传；即便在缺口持续活跃的流送压测期，因为采样完全落在既有的帧槽栅栏保护范围内、且复用同一块内存缓冲区，CPU 帧耗时 p95 与关闭档无明显差异。

## 五、6.6 阶段的改动概要与关键取舍

6.6 落地分为两笔提交：

- **主体实现（10 个文件，+426 / −40 行）**：在实例表新增 `b9` 缺口环绑定；在 `cull.wgsl` 与 `build_indirect.wgsl` 各自只加一条语句级别的清零与置位逻辑；在驻留管理器中实现 `GapMode`、`GapSnapshot`、`gap_asset_ids` 与合并裁决；在帧首接入无阻塞采样；补齐 BRP 三接口与导出。
- **压测脚本（1 个文件，+310 行）**：新增 `tools/scene_gap.py` 覆盖十项验收。

这一阶段有三个很务实的设计取舍：第一，把 GPU 缺口定位为“补货建议”而不是“硬性命令”，预算、冷却和淘汰权全留在 CPU 原位；第二，每个实例槽只有唯一的写入者，完全不需要昂贵的 GPU 原子操作，配合“视锥清零 + 命令组装置位”的两段写法，在剔除开启时连 CPU 都不必帮 GPU 清缓冲；第三，保留 `GpuOnly` 用来严格证明缺口链足以独立驱动高模补货，同时将默认模式保守设为 `Off`，由调试命令或压测脚本按需开启。

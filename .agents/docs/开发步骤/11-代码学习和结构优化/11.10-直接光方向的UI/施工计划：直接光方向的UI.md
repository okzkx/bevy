# 施工计划：直接光方向的 UI（11.10）

**状态：⬜ 已立案（2026-12-10 用户增补；未开工）**。任务面板见 [段 README](README.md)。

**一句话说明**：本段给方向光补一条面板内的方向 UI——方位/仰角滑杆、可拖的方位罗盘与仰角弧、TOD 仰角读数与角度预设，写回沿 `SunOrbit` → `apply_sun_rotation` 这条既有路径（与中键拖拽、BRP `sun_set` 同源）；本段只加 UI，不改方向光模型、不改 WGSL 与光照算法、不新增 BRP 方法、不做视口内 3D gizmo，也不放开地平线以下的夜间位姿（归条目 24）。

---

## 1. 背景与已核实事实

### 1.1 用户口径

- 2026-12-10 用户在外置拓展需求里登记「直接光方向的 UI」（条目 25，本次转正为步骤 11.10）。
- 诉求：在面板里精确设置/复现太阳方位与仰角，配合 11.9 的 TOD 关键帧做 A/B 与截图；现状仍只能中键拖拽或敲 BRP。

### 1.2 现役方向光入口（已核实）

- 状态组件：`SunOrbit { azimuth, elevation }`（`ash_renderer/src/scene/mechanism/interaction/light_control.rs:30`），`from_dir` 反解、`sun_dir` 合成。
- 限位：`MIN_SUN_ELEVATION = 0.0`、`MAX_SUN_ELEVATION = 89°`（`light_control.rs:20-21`），`clamp_elevation`（`:24`）。
- 写回：`apply_sun_rotation(orbit, transform)` = `transform.look_at(-orbit.sun_dir(), Vec3::Y)`（`light_control.rs:64`）。
- 中键拖拽：`light_control`（`light_control.rs:80`）在 `Update` 里用 `DragSession::track(..., capture.over_ui)` 判定，拖时 `light_rotate` 后 `apply_sun_rotation`；首次接管打日志。
- BRP：`sun_get` 读 `(SunOrbit, GlobalTransform, DirectionalLight)`（`ash_renderer/src/remote/edit/scene.rs:188`）；`sun_set` 接可选 `azimuth_deg/elevation_deg/illuminance`，缺省项保持，写回同样 `clamp_elevation` + `apply_sun_rotation`（`scene.rs:215`），注释明确“写后同帧生效”。
- 户外自动光位：`auto_frame_scene`（`ash_renderer/src/scene/content/camera.rs:161`）在场景 pending 时按对角线把太阳设为 `OUTDOOR_SUN = (55°, 135°, 100000 lx)`（`camera.rs:43`），面板写值被它覆盖的窗口只在“场景仍 pending”的帧，先后见 D4。

### 1.3 面板落点（已核实）

- `ToolPage` 现为 14 页（`ash_renderer/src/overlay/tool_window/mod.rs:63`），`GROUPS` 导航分组在 `mod.rs:143`，页面分发在 `ToolWindowParams::show`（`mod.rs:448` 起，Sky 分支在 `:552`）。
- 天空页只有圆盘半径/增益（`ash_renderer/src/overlay/tool_window/sky.rs:124`），没有方向控件；颜色页 TOD 只读仰角与关键帧编辑（`ash_renderer/src/overlay/tool_window/grading.rs:94`），数据来自 `TodGradeState`。
- `TodGradeState` 由 `update_tod_grade`（`ash_renderer/src/driver/view/grade.rs:24`）按 `SunOrbit.elevation` 每帧插值刷新；固定 5 条默认关键帧在 `ash_renderer/src/render/passes/post/tod_grade.rs:32`。
- 工具窗口在 `Update` 中运行；指针占用由 `publish_pointer_capture`（`ash_renderer/src/overlay/framework/ui.rs:113`，`PointerCaptureSet`）发布，`PointerCapture` 只有 `over_ui` / `wants_keyboard`（`ash_renderer/src/scene/mechanism/interaction/pointer_capture.rs:9-15`）。egui 内的滑杆/拖拽由框架 `ui_drag` 门槛处理（`overlay/framework/ui.rs:257-270`）。
- 面板改 Transform 的既有通道：实体树拖拽走 `TransformEditQueue`（`tool_window/mod.rs:394-396`），由编辑落地系统消费；方向控件是否复用见 D3。

## 2. 交付范围

1. 方位角滑杆 0–360°（环绕）与仰角滑杆 0–89°，与 `clamp_elevation` 同界。
2. egui 自绘方位罗盘 + 仰角弧，指针拖动改方向，与滑杆双向同步；显示 `sun_dir` 与 TOD 当前仰角（读 `TodGradeState`，不重复算）。
3. 可选（D2）：照度（lx）与颜色；照度写 `DirectionalLight.illuminance`。
4. 预设（D5）：室内默认位姿、`OUTDOOR_SUN`、11.9 五条 TOD 关键帧仰角，一键对准便于 A/B。
5. 写回同源：面板改 `SunOrbit` 后调用 `apply_sun_rotation`，BRP `sun_get` 读数与面板一致。

## 3. 实现草案

### 3.1 数据与调度

- 在 `ToolWindowParams` 上加 `Query<(&mut SunOrbit, &mut Transform, &mut DirectionalLight)>`，面板仅在恰好命中 1 个方向光时可用；缺席显示“无方向光”。
- 若工具窗口在 `Update` 内先于 `PostUpdate` 的 Transform 传播写回，则同帧生效；若框架调度在传播之后，则改走 `TransformEditQueue`，由编辑落地系统在 `Update` 写。两条路的验收都是“写后同帧 `sun_get` 读得到新角”（D3）。
- 写后同帧 `update_tod_grade` 读 `SunOrbit` 刷新 `TodGradeState`，面板读数不滞后。

### 3.2 控件

- 滑杆：`egui::Slider`，方位/仰角步进 0.1°；方位写回后 `rem_euclid(360)`。
- 罗盘：`ui.allocate_painter` 画圆、方位盘与太阳点；`response.dragged()` 时把指针相对圆心的角度映射到方位，半径（或独立仰角弧）映射到仰角，拖动过程始终 `clamp_elevation`。
- 双向同步：同一份 `SunOrbit` 同时驱动滑杆与罗盘，不维护第二份 UI 状态。
- 键盘微调默认不做（D4），避免与漫游键和 `wants_keyboard` 仲裁冲突。

### 3.3 预设与读数

- 预设是 `(azimuth_deg, elevation_deg, illuminance)` 常量；`OUTDOOR_SUN` 数值来自 `camera.rs:43`，若可见性不足则复制并在单测里对表。
- TOD 五条关键帧的仰角从 `ColorGradingSettings.tod.keyframes` 读，方位保持当前值；只读关键帧，不写回数组。
- 读数行：方位/仰角、`sun_dir`、TOD 当前仰角与校色输出，与颜色页口径一致。

### 3.4 仲裁

- 罗盘/滑杆拖动期间 egui 接受指针，`publish_pointer_capture` 让 `over_ui` 为真，`light_control` 按既有条件跳过中键拖拽。
- 中键拖拽与面板同写 `SunOrbit`：同帧按系统顺序后写者生效；顺序由 D3 定死并写进判定线。
- 面板与 BRP `sun_set` 都走 `apply_sun_rotation`，不存在第二套变换。

## 4. 判定线草案

1. `cargo test -p ash_renderer --lib` 全过、`cargo clippy -p ash_renderer` 零新增 warning；无操作时画面与 BRP 读数逐位一致。
2. 滑杆写方位/仰角后，BRP `ash_renderer/sun_get` 的 `azimuth_deg/elevation_deg` 与面板读数一致（误差 ≤0.1°）。
3. 罗盘拖动与滑杆写同一角度，`sun_get.sun_dir` 与 `light_forward` 一致（浮点容差）。
4. 仰角始终夹在 0–89°，方位归一到 [0,360)；越界与极端输入不产生 NaN/翻转。
5. 面板改向后同帧 `TodGradeState.elevation_deg` 跟随，颜色页读数与面板一致。
6. 预设对准 `OUTDOOR_SUN` 与 TOD 五条关键帧仰角，读数与常量/关键帧一致。
7. 指针仲裁：指针在面板上时中键拖拽不转太阳；离开面板后恢复，无卡死与角度跳变。
8. 运行实例可用时做三时刻（日出/正午/日落）截图读图，方向、读数与画面一致。

## 5. 待钉明（开工前拍板）

- D1 新开「直接光」页，还是并入「程序化天空盒」页？建议新页：天空页现有 `SkySettings`（散射/圆盘）与方向控件状态不同源，混页会让两类资源耦合；代价是导航多一项。
- D2 第一版是否含照度/颜色？建议含照度（BRP 已有同名参数），颜色列后续。
- D3 写回通道与系统顺序：`ToolWindowParams` 直写 `Query`，还是复用 `TransformEditQueue`？以“同帧生效、无双写”为准，并在开工时用运行读数验证。
- D4 与 `auto_frame_scene` 的先后：场景 pending 期间面板写值被自动机位覆盖是否接受？建议面板在自动机位完成后再使能，或写后重设 pending。
- D5 预设集合与是否允许“存当前角度为预设”（默认不做持久化）。

## 6. 边界

- 只加 UI 层与写回调用；不改方向光模型、光照算法、WGSL、UBO 布局与 BRP 方法名/字段。
- 不做视口内 3D 太阳 gizmo（条目 4）；不放开 `MIN_SUN_ELEVATION`（夜归条目 24）；不接管 11.9 的 TOD 插值数学与 ACES 标定。
- 不改 `SkySettings` 与 `ColorGradingSettings` 的既有字段语义；预设只读关键帧仰角，不写回。
- 面板 UI 状态沿用现有 `ToolWindowState` 落盘机制，不新增场景资产持久化。

## 7. 依赖与顺序

- 前置：11.9 已收官（TOD 读数与关键帧可用）；与 11.4、11.7 无文件级冲突。
- 开工先读：`light_control.rs`、`remote/edit/scene.rs`（sun_get/sun_set）、`overlay/framework/ui.rs`（指针发布与 `ui_drag`）、11.9 段施工计划 §1.3/§2。
- 流程：立案（本文件）→ 实现并写段内记录 `11.10.1-…` → 判定线核销 `11.10.K-判定线核销.md` → 段 README 收官。

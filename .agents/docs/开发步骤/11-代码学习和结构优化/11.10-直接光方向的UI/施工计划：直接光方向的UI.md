# 施工计划：直接光方向的 UI（11.10）

**状态：⬜ 已立案（2026-12-10 用户增补；未开工）**。任务面板见 [段 README](README.md)。

**一句话说明**：本段给方向光补一条可读可调的方向 UI——面板内方位/仰角滑杆、右上角与 4.7 视角方向指示器并列的第二个坐标轴指示器（同 `AxisGizmo` 实现，灯局部 +Z 指向 `sun_dir`）、TOD 仰角读数与角度预设（指示器可在面板内开关，默认开），写回沿 `SunOrbit` → `apply_sun_rotation` 这条既有路径（与中键拖拽、BRP `sun_set` 同源）；本段只加 UI，不改方向光模型、不改 WGSL 与光照算法、不新增 BRP 方法、不做视口内 3D gizmo（场景内拾取 gizmo 归条目 4），也不放开地平线以下的夜间位姿（归条目 24）。

---

## 1. 背景与已核实事实

### 1.1 用户口径

- 2026-12-10 用户在外置拓展需求里登记「直接光方向的 UI」（条目 25，本次转正为步骤 11.10）。
- 诉求：在面板里精确设置/复现太阳方位与仰角，配合 11.9 的 TOD 关键帧做 A/B 与截图；现状仍只能中键拖拽或敲 BRP。
- 2026-12-10 同日用户补充口径：方向 UI 的可视化按 4.7 的视角方向 UI 同一实现——再加一套坐标系放在右上角视角指示器旁边，光的方向按 +Z 显示；实体 +Z 的口径核实见 §1.5；同日再补：光方向盘要能在调试面板开关（相机方向盘的开关注 12.2（原 11.13））。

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

### 1.4 视角方向指示器与第二个坐标系（已核实）

- 现有「视角方向 UI」就是 4.7 的右上角坐标轴指示器：`overlay/widgets/axis_gizmo.rs`（`AxisGizmo`，`:8`），输入只有 `cam_rotation: Option<Quat>`；`RADIUS = 34.0`、`MARGIN = 24.0`（`:15-16`），圆心 = 屏右上角内缩 `RADIUS + MARGIN`（`:25-28`），世界三轴经 `cam_rot.inverse()` 投到视空间、屏幕取 `(d.x, -d.y)`，背向轴先画、近轴压上层（`:41-70`）。纯显示、零写路径、零新 GPU 资源，形状走 `EguiFrame.gizmo`。
- 显示门：`run_egui_pass`（`overlay/framework/ui.rs:229`）的 `gizmo_due = !pass_ever_ran || size_changed || cam_rot_changed`（`:287`）；相机查询在 `DebugUiParams`（`:191-192`），gizmo 子 pass 喂空事件 `RawInput`（`:337-344`），不参与指针仲裁；面板层可见性用 `move_to_top` 补记（`:345-352`）。指示器不进工具窗口、默认常显（`overlay/tool_window/mod.rs:2-3` 的注释）；本段给光盘加面板开关（默认开，关闭后 gizmo 子 pass 不画光盘），相机盘的开关归 12.2（原 11.13）。
- 加第二个坐标系的硬改动点：gizmo 的输入要加方向光朝向（`SunOrbit` 或 `Transform`/`GlobalTransform`），`gizmo_due` 要加“方向光朝向变化 + 在场变化”条件（在 `PassGate.last_cam_rot`（`:211`）旁加 `last_light_rot`），否则只转太阳（滑杆或 `sun_set`）时指示器不重绘；表盘位置在视角指示器左侧同半径并列，两盘不重叠；开关状态放内存资源 `AxisGizmoSettings`（`show_light`，默认 true），不写 `saved_ui_state`——该文件明确只存窗口用法、不存渲染设置（`saved_ui_state.rs:1-5`），重启回默认。
- 4.7 施工记录（`../../4-可靠增量链路/4.7-坐标轴指示器/4.7.1-右上角坐标轴指示器施工记录：视空间投影与拖拽跟拍验证.md:18`）已记同一投影口径，本段复用不重写。

### 1.5 +Z 口径（已核实）

- Bevy 的 `Transform::forward()` 是 `-local_z()`（`crates/bevy_transform/src/components/transform.rs:324`），`back()` 是 `+local_z()`（`:330`）；方向光沿实体 forward 照射（`scene/content/lights.rs:4`、`light_control.rs:63`），灯光 UBO 里写的却是 `dir_to_light = light.transform.back()`（`crates/bevy_pbr/src/render/light.rs:1830`）——即 +Z 是“从表面指向光源”的方向，与 N·L 同向。
- 本工程 `apply_sun_rotation` = `transform.look_at(-orbit.sun_dir(), Vec3::Y)`（`light_control.rs:65`），所以实体 +Z = `sun_dir`（指向太阳），-Z = 照射方向；`light_control.rs:189-203` 的单测正是断言 forward 背对太阳。`SunOrbit` 的方位角 0 也定义在 +Z 侧（`light_control.rs:31`、`:47-51`）。
- 对外读数：`sun_get` 同时给 `sun_dir`（+Z 口径）与 `light_forward`（-Z 口径）（`remote/edit/scene.rs:188-200`）。因此指示器画实体局部轴、把 +Z 作为“光的方向（指向太阳）”与 `sun_dir` 对读；若要看光线去向则取 -Z（指示器默认只强调 +Z，必要时给 -Z 一条淡线，归 D6）。

## 2. 交付范围

1. 方位角滑杆 0–360°（环绕）与仰角滑杆 0–89°，与 `clamp_elevation` 同界。
2. 右上角新增第二个坐标轴指示器：与 4.7 `AxisGizmo` 同实现（同一 `EguiFrame.gizmo` 形状通道、同半径同底盘），输入方向光朝向，放在视角指示器左侧并列；画灯局部三轴，+Z 轴即 `sun_dir`（指向太阳，与 `sun_get.sun_dir` 对读），-Z 为照射方向（§1.5）；面板加「显示光方向指示器」复选框（默认开，关闭后不画光盘、相机盘照旧）。
3. 面板读数行：`sun_dir`、灯 `forward`、TOD 当前仰角（读 `TodGradeState`，不重复算）；滑杆与指示器同一份 `SunOrbit`，不维护第二份 UI 状态。
4. 可选（D2）：照度（lx）与颜色；照度写 `DirectionalLight.illuminance`。
5. 预设（D5）：室内默认位姿、`OUTDOOR_SUN`、11.9 五条 TOD 关键帧仰角，一键对准便于 A/B。
6. 写回同源：面板改 `SunOrbit` 后调用 `apply_sun_rotation`，BRP `sun_get` 读数与面板一致。

## 3. 实现草案

### 3.1 数据与调度

- 在 `ToolWindowParams` 上加 `Query<(&mut SunOrbit, &mut Transform, &mut DirectionalLight)>`，面板仅在恰好命中 1 个方向光时可用；缺席显示“无方向光”。
- 若工具窗口在 `Update` 内先于 `PostUpdate` 的 Transform 传播写回，则同帧生效；若框架调度在传播之后，则改走 `TransformEditQueue`，由编辑落地系统在 `Update` 写。两条路的验收都是“写后同帧 `sun_get` 读得到新角”（D3）。
- 写后同帧 `update_tod_grade` 读 `SunOrbit` 刷新 `TodGradeState`，面板读数不滞后。
- 指示器输入：在 `DebugUiParams` 加只读 `Query<&SunOrbit, With<DirectionalLight>>`（或在面板查询里兼任），沿用现有参数束惯例，不把查询散成新的系统参数。

### 3.2 控件与指示器

- 滑杆：`egui::Slider`，方位/仰角步进 0.1°；方位写回后 `rem_euclid(360)`。
- 第二个坐标系：写 `LightGizmo`（或把 `AxisGizmo` 抽成“旋转 + 圆心 + layer id”的参数化版本），投影取 `cam_rot.inverse() * light_rot * axis`——灯局部轴在相机视空间里画，+Z 箭头直接指向太阳；颜色沿用三轴色，+Z 端点加“光”字或太阳点区分于视角盘。放置 = 视角盘圆心向左移 `2*RADIUS + 间距`（间距 12–16 pt，开工按截图定）。
- 重绘门控：`gizmo_due` 追加 `light_rot_changed`（`Option<Quat>` 与 `last_light_rot` 比较，`None` 也要参与，灯增减时重画）；`SunOrbit` 是方向真源，优先读它，读 `Transform` 则须钉 `run_egui_pass` 与 `light_control`/`apply_sun_rotation` 的同帧先后（§7）。
- 开关门：面板勾选写 `AxisGizmoSettings.show_light`；`gizmo_due` 并联 `settings_changed`（关闭后即使灯在转也不重画光盘），绘制时光盘按 `show_light` 跳过，相机盘与 pass 代数不受影响；勾回同帧出现。
- 指示器纯显示（与 4.7 同实现）：gizmo 子 pass 没有事件，不能拖它改方向；方向输入仍走滑杆（视口内中键拖拽与 BRP 不变）。
- 罗盘/仰角弧（D7）：第一版默认不做；若保留，只作面板内备用控件，与滑杆共享 `SunOrbit`，不引入第二套状态。
- 键盘微调默认不做（D4），避免与漫游键和 `wants_keyboard` 仲裁冲突。

### 3.3 预设与读数

- 预设是 `(azimuth_deg, elevation_deg, illuminance)` 常量；`OUTDOOR_SUN` 数值来自 `camera.rs:43`，若可见性不足则复制并在单测里对表。
- TOD 五条关键帧的仰角从 `ColorGradingSettings.tod.keyframes` 读，方位保持当前值；只读关键帧，不写回数组。
- 读数行：方位/仰角、`sun_dir` 与灯 `forward`、TOD 当前仰角与校色输出，与颜色页口径一致。

### 3.4 仲裁

- 第二个指示器纯显示，不参与指针仲裁：`publish_pointer_capture` 与 `over_ui` 判定不变，它不新增命中区；滑杆拖动期间 egui 接受指针，`light_control` 按既有条件跳过中键拖拽。
- 中键拖拽与面板同写 `SunOrbit`：同帧按系统顺序后写者生效；顺序由 D3 定死并写进判定线。
- 面板与 BRP `sun_set` 都走 `apply_sun_rotation`，不存在第二套变换。

## 4. 判定线草案

1. `cargo test -p ash_renderer --lib` 全过、`cargo clippy -p ash_renderer` 零新增 warning；无操作时画面与 BRP 读数逐位一致。
2. 滑杆写方位/仰角后，BRP `ash_renderer/sun_get` 的 `azimuth_deg/elevation_deg` 与面板读数一致（误差 ≤0.1°）。
3. 滑杆写方位/仰角后，`sun_get.sun_dir` 与 `light_forward` 反向（点积 ≈ -1，浮点容差），两者与 `SunOrbit` 同源。
4. 仰角始终夹在 0–89°，方位归一到 [0,360)；越界与极端输入不产生 NaN/翻转。
5. 面板改向后同帧 `TodGradeState.elevation_deg` 跟随，颜色页读数与面板一致。
6. 预设对准 `OUTDOOR_SUN` 与 TOD 五条关键帧仰角，读数与常量/关键帧一致。
7. 指针仲裁：指针在面板上时中键拖拽不转太阳；离开面板后恢复，无卡死与角度跳变。
8. 运行实例可用时做三时刻（日出/正午/日落）截图读图，方向、读数与画面一致。
9. 指示器语义：`LightGizmo` 的 +Z 与 BRP `sun_get.sun_dir` 点积 ≈1（≤1e-3），-Z 与 `light_forward` 点积 ≈1。
10. 重绘：相机静止、只改太阳（滑杆或 `sun_set`）时指示器同帧转动；无操作时 gizmo pass 仍跳过（`EguiPassTiming` 与代数不涨），不因第二个盘常驻重跑。
11. 布局：两指示器不重叠、不压工具窗口；窗口尺寸与 ppp 变化后位置正确；方向光缺席/多盏时指示器按 D8 口径隐藏。
12. 开关：勾掉「显示光方向指示器」后无光盘绘制、相机盘照旧；勾回同帧出现；重启回默认开（内存态）；与 12.2（原 11.13）相机盘开关互不影响。

## 5. 待钉明（开工前拍板）

- D1 新开「直接光」页，还是并入「程序化天空盒」页？建议新页：天空页现有 `SkySettings`（散射/圆盘）与方向控件状态不同源，混页会让两类资源耦合；代价是导航多一项。
- D2 第一版是否含照度/颜色？建议含照度（BRP 已有同名参数），颜色列后续。
- D3 写回通道与系统顺序：`ToolWindowParams` 直写 `Query`，还是复用 `TransformEditQueue`？以“同帧生效、无双写”为准，并在开工时用运行读数验证。
- D4 与 `auto_frame_scene` 的先后：场景 pending 期间面板写值被自动机位覆盖是否接受？建议面板在自动机位完成后再使能，或写后重设 pending。
- D5 预设集合与是否允许“存当前角度为预设”（默认不做持久化）。
- D6 第二个坐标系的投影口径：`cam_rot^-1 * light_rot * axis`（灯局部轴在相机视空间，+Z 箭头指向太阳；推荐）还是 `light_rot^-1 * axis`（世界轴在灯空间，等价于“从灯看世界”）？两者都“同实现”，但只有前者让 +Z 直接表达光的方向。
- D7 罗盘/仰角弧去留：新增指示器后第一版是否还做可拖罗盘？建议不做（滑杆 + 指示器已覆盖“可读可调”），把“拖坐标系改方向”留给后续段；若要做，命中区必须放进面板 pass（gizmo 子 pass 零事件）。
- D8 灯缺席/多盏口径：面板与指示器统一为“恰好 1 盏方向光才可用/显示”，0 盏显示“无方向光”、>1 盏隐藏并提示；与 11.10 面板条件同口径。
- D9 开关口径：默认开/默认关？落盘还是内存态？建议默认开、内存态（与 12.2（原 11.13）相机设置同口径，不把渲染开关塞进 `saved_ui_state`）；两盘开关各归所属段（光盘归本段、相机盘归 12.2（原 11.13）），共用 `AxisGizmoSettings` 资源。

## 6. 边界

- 只加 UI 层与写回调用；不改方向光模型、光照算法、WGSL、UBO 布局与 BRP 方法名/字段。
- 第二个坐标系是 overlay 层纯显示（与 4.7 同类，走既有 `EguiFrame.gizmo` 通道、零新 GPU 资源），不是视口内 3D 太阳 gizmo，不拾取、不拖拽、不新增 pass；场景内 3D 拾取 gizmo 归条目 4。开关只改光盘绘制门，不改 `AxisGizmo` 的投影/排序/半径，不改 4.7 相机盘行为。
- 不放开 `MIN_SUN_ELEVATION`（夜归条目 24）；不接管 11.9 的 TOD 插值数学与 ACES 标定。
- 不改 `SkySettings` 与 `ColorGradingSettings` 的既有字段语义；预设只读关键帧仰角，不写回。
- 面板布局状态沿用现有 `ToolWindowState` 落盘机制，不新增场景资产持久化；指示器开关是渲染显示门，放内存资源 `AxisGizmoSettings`，不进 `saved_ui_state`（该文件只存窗口用法）。

## 7. 依赖与顺序

- 前置：11.9 已收官（TOD 读数与关键帧可用）、4.7 坐标轴指示器已收官（`axis_gizmo` 与 gizmo 显示门可复用）；与 11.4、11.7 无文件级冲突。
- 开工先读：`light_control.rs`、`remote/edit/scene.rs`（sun_get/sun_set）、`overlay/framework/ui.rs`（指针发布、`ui_drag`、`gizmo_due` 与 `PassGate`）、`overlay/widgets/axis_gizmo.rs`、11.9 段施工计划 §1.3/§2、4.7.1 施工记录。
- 开工先核：`run_egui_pass` 与 `light_control`/`apply_sun_rotation` 在 `Update` 的同帧先后（决定指示器读 `SunOrbit` 还是 `Transform`）。
- 流程：立案（本文件）→ 实现并写段内记录 `11.10.1-…` → 判定线核销 `11.10.K-判定线核销.md` → 段 README 收官。

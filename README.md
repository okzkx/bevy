# 灰烬渲染器

> **ash_renderer（Bevy 宿主 + Rust/ash）** · 基于 Bevy ECS 宿主与纯 Rust/ash 自建的 Vulkan Bindless GPU-driven 实时渲染器。

本仓库在开源 Bevy 引擎宿主之上禁用官方渲染管线，从零搭建现代 Vulkan 延迟渲染与全局光照实验平台，并与外部 **场景编辑器（`agy-scenes`）** 通过 BRP 协议联动，实现场景热切、实时光影/色彩调参与性能监控。

---

## 核心能力

- **Bindless GPU-driven 渲染架构**：统一全局几何/材质/纹理描述，支持 glTF 大型正式场景（Sponza、zero_day、Emerald Square、Poly Haven）批量上传、增量增删改与延迟安全回收。
- **GPU 剔除、LOD 与分级预算流送**：多级视锥与遮挡剔除、GPU LOD 选择及面向大场景的分级流送预算治理。
- **完整延迟渲染与光影管线**：G-buffer、Filament PBR、多光源、Shadow v2 级联软阴影、程序化物理天空、IBL 环境光、SSAO、SSR、表面缓存全局光照（SCGI v2）与完整后处理/色调映射。
- **外置编辑器 BRP 协议联动**：通过 BRP JSON-RPC 暴露场景热切、管线模式、着色器热重载、曝光/分级/TOD 调参、实体层级检视与 GPU 耗时统计，供 `agy-scenes` 独立桌面端与 MCP 面板实时操控。

---

## 快速构建与运行

```powershell
# 编译 Release 渲染器可执行产物（target\release\ash_renderer.exe）
cargo build --release --manifest-path ash_renderer/Cargo.toml -p ash_renderer

# 直接运行默认场景
cargo run -p ash_renderer

# 指定室内 / 室外测试场景启动
cargo run -p ash_renderer -- --scene scenes/indoor/zero_day/zero_day_measure_one.glb
cargo run -p ash_renderer -- --scene scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf
```

---

## 项目文档与上游说明

- **开发路线图与全步骤记录**：见 [.agents/steps/学习目标实现步骤.md](.agents/steps/学习目标实现步骤.md)。
- **渲染器子工程快速说明**：见 [ash_renderer/README.md](ash_renderer/README.md)。
- **上游引擎说明**：本仓库基于开源 [Bevy](https://bevy.org) 游戏引擎（MIT / Apache-2.0 双许可）构建宿主框架，上游许可见 [LICENSE-MIT](LICENSE-MIT) 与 [LICENSE-APACHE](LICENSE-APACHE)。

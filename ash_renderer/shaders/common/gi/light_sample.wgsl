// 光源侧采样清单记录定义（跨端契约）：生产者 `scene/gi/estimate/light_sampling.wgsl`，
// 消费者 `scene/gi/estimate/estimation.wgsl`；宿主镜像见 `ash_render_features::gi::resources::table_schema`（64B）。
// 只放结构定义，不声明任何 @group/@binding。
// #import core/math

// 一条光源侧采样（64B）。
struct LightSample {
    // xyz = 命中点世界位置；w = 灯到命中点的距离（米）。
    hit_pos: vec4f,
    // xyz = 命中点法线（已翻到与射线同侧）；w = 1/pdf。
    hit_normal: vec4f,
    // 命中点反照率（base color × 贴图）。
    albedo: vec4f,
    // x = 灯号（光源紧凑表下标）；y = 1 有效 / 0 无效；zw 保留。
    info: vec4u,
}

// 透明 GPU bitonic 排序（compute 单入口）：把 collect 产的 (深度键, 行)
// 对按键升序全排——键 = 包围盒中心视深（clip.w），padding = -inf（宿主
// 每帧填）。gather 从升序数组**尾部反向**取（最远先画 = back-to-front，
// 物体级近似排序）。
//
// 网络形状（标准 bitonic，N = TRANSPARENT_CAPACITY = 16384，pow2）：
//   for k in 2..=N (×2)  { for j in k/2..1 (÷2) { dispatch(k, j) } }
// 105 次派发，每派发 N/2 线程各管一对 (i, i+j)；配对块由 j 决定。
// push（var<immediate>，8B）：(k, j) 段参数——宿主预生成整段序列逐派发。
//
// 并发：每线程独占读改写一对 (i, i+j)，无写冲突；派发之间的屏障由录制层
// 逐次插入（compute 读写 → compute 读写）。

const TRANSPARENT_CAPACITY: u32 = 16384u;  // transparent_targets.rs 同名常量

@group(0) @binding(0) var<storage, read_write> t_index_list: array<u32>;
@group(0) @binding(1) var<storage, read_write> t_keys: array<f32>;

var<immediate> push: PushSort;
struct PushSort {
    k: u32,  // 当前段长（2 的幂，决定升/降方向）
    j: u32,  // 段内配对距离
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    // push.j 恒为 2 的幂：用位掩码取代整数除法与取模，逐位等价于 `(gid.x / j) * (2*j) + (gid.x % j)`。
    let mask = push.j - 1u;
    let i = ((gid.x & ~mask) << 1u) | (gid.x & mask);
    let partner = i | push.j;
    // 容量与派发恒定匹配；守卫保留给越界派发配置错误的防御。
    if partner >= TRANSPARENT_CAPACITY {
        return;
    }
    // 方向由段长 k 决定（经典 bitonic：k 块前半升后半降），j 是段内配对距离。
    // 最外层方向按容量选为全升序，保证 -inf padding 落在前缀。
    let ascending = (i & push.k) == 0u || push.k == TRANSPARENT_CAPACITY;
    let a = t_keys[i];
    let b = t_keys[partner];
    let swap = select(b > a, a > b, ascending);
    if (swap) {
        t_keys[i] = b;
        t_keys[partner] = a;
        let ia = t_index_list[i];
        let ib = t_index_list[partner];
        t_index_list[i] = ib;
        t_index_list[partner] = ia;
    }
}

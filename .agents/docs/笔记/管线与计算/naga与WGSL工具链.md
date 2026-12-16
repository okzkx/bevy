# naga 与 WGSL 工具链：从 WGSL 源码到可消费的 SPIR-V

如果你想用 naga（Rust 生态里的着色器翻译器）把一段 HLSL（DirectX 常用的着色器语言）直接编译成 SPIR-V（Vulkan 管线真正读取的二进制着色器字节码），第一步就会卡住：naga `30.0.1` 只支持从 WGSL（WebGPU 着色器语言）、GLSL（OpenGL 着色器语言）和 SPIR-V 读入，`hlsl-out` 只是输出方向——它能把别的语言翻译成 HLSL，却读不懂 HLSL。换成 WGSL 跑通后，紧接着又会撞上第二道坎：当你用不定长的 `binding_array<T>`（WGSL 里把一组同类型贴图或采样器绑成数组的写法）时，naga 吐出来的 SPIR-V 漏写了 `RuntimeDescriptorArray` 这个 capability（能力声明，写在 SPIR-V 文件头里用来告诉驱动“本着色器用到了哪些扩展特性”）。`spirv-val`（Vulkan SDK 自带的 SPIR-V 规范校验工具）会直接拒收，Vulkan 验证层也会按 `VUID-04680`（Vulkan 规范里的合法性条款编号）报错。

**这套工具链完全能稳定用在生产里，但 naga 和 WGSL 各有几个固定的缺口；本仓库的做法是不魔改工具链源码，而是给每个缺口配一道构建期自动检查、结果完全确定的工程手段。**

本仓库在 `ash_renderer/Cargo.toml` 里精确锁定 `naga = "=30.0.1"`，在 `ash_renderer/build.rs`（Cargo 编译前自动执行的构建脚本）里把所有 WGSL 着色器编成 SPIR-V 交给 Vulkan。对 Vulkan 来说，它只认 SPIR-V，源语言选什么完全是工程权衡。下面把我们在源语言选择、capability 自动补丁、WGSL 语言坑、公共片段预展开、跨端结构体布局核对以及 `build.rs` 实践上踩过的坑和解法一次讲清。

## 1. 为什么选 WGSL 直译，把 HLSL 留作备用

naga 的输出端覆盖 SPIR-V、MSL（Apple Metal 着色器语言）、GLSL、HLSL 和 WGSL，但输入端没有 HLSL；本仓库只开了 `wgsl-in` 和 `spv-out` 两个特性。如果要改写 HLSL，就意味着必须放弃纯 Rust 的 naga，整条换成外部的 DXC 或 glslang（Vulkan SDK 自带的 HLSL 编译工具），也就失去了 Cargo 锁版本、跨机器一致构建的好处。

因此我们选了 WGSL → naga → SPIR-V，把 HLSL 降成备用方案（只有哪天 naga 实在表达不了必需特性时才触发，至今没遇到）。这不是因为 WGSL 天生比 HLSL 高级，而是按本仓库条件算出来的现实账：

- **构建可控**：naga 是纯 Rust 依赖，写在 `build.rs` 里随项目一起编译，锁死 `=30.0.1` 就能锁死编译行为；而 DXC 跟着本机安装的 Vulkan SDK 走，不同人或不同机器升级 SDK，编译器行为就可能悄悄漂移。
- **贴合 Bevy 生态**：Bevy 自己的相机布局、矩阵约定、prepass（前置通道）和材质参考着色器全都是 WGSL。如果这边写 HLSL，每次参考 Bevy 代码都得手工翻译一遍，升级 Bevy 后还得再对一遍。
- **真正费功夫的地方两种语言都躲不掉**：着色器体量不算巨大时，语法差异很小；真正花精力的是核对描述符绑定槽位、SPIR-V 能力声明和结构体字节偏移，这部分换 HLSL 一样要做。

备用方案（HLSL → DXC → SPIR-V）本机工具已经齐备。如果真有一天需要切换，必须重跑全套验证：绑定数组写法、非一致索引标注（HLSL 里是 `NonUniformResourceIndex()`）、所需 capability、字段偏移，并且过 `spirv-val`，任何验收标准都不会因为换了编译器而放松。

## 2. SPIR-V 的 capability 补丁：补什么、怎么补、怎么兜底

**先看缺口到底是什么。** 当 WGSL 里写了不定长数组 `binding_array<T>`（长度不在着色器里写死，由宿主创建描述符集时决定）时，naga 会在 SPIR-V 里生成一条 `OpTypeRuntimeArray`（运行时数组类型指令）并用在 `UniformConstant` 存储类别（专门存放纹理、采样器等描述符资源的区域）上。按 Vulkan 规范（`VUID-StandaloneSpirv-OpTypeRuntimeArray-04680`），用到了这条指令就必须在文件头声明 `RuntimeDescriptorArray` capability，但 naga `30.0.1` 的 SPIR-V 后端没有自动补写这两枚和类型对应的 capability（`RuntimeDescriptorArray` 和 `SampledImageArrayNonUniformIndexing`），所以 `spirv-val` 直接判非法。注意，如果是定长数组 `binding_array<T, N>`，原生就合法，不会触发这个缺口；另外，非一致索引的 `NonUniform` 装饰（告诉 GPU 同一组并行线程里大家访问的贴图编号不一样）naga 会自动生成，也会顺手写上 `ShaderNonUniform` capability 和 `SPV_EXT_descriptor_indexing` 扩展声明，补丁不需要操心这部分。

**补丁怎么做？** `ash_renderer/build.rs` 里写了一个约 60 行的确定性纯函数，流程非常干净：

1. 把 SPIR-V 二进制当作一串 32 位整数词流来扫：第一遍跳过文件头后顺着找完所有连续的 `OpCapability` 指令，记下 capability 区段的末尾位置；第二遍接着找完连续的 `OpExtension` 指令，记下 extension 区段的末尾位置。
2. 缺哪个就补哪个：把缺失的 `RuntimeDescriptorArray` 和 `SampledImageArrayNonUniformIndexing` 插在 capability 区段末尾，把缺失的 `SPV_EXT_descriptor_indexing` 插在 extension 区段末尾。**顺序不能错**——SPIR-V 规范硬性要求所有 `OpCapability` 必须排在 `OpExtension` 前面。
3. 如果某条声明已经存在就不重复插（幂等），且补丁只动文件头声明段，完全不改后面的任何一条计算指令。

这个补丁不是“瞎改到能过就行”的黑箱，我们可以直接扫描词流来核对插入前后的结果：文件头里有哪些 capability、哪些扩展、出现了几次 `OpTypeRuntimeArray`、有多少处 `NonUniform` 装饰、每个 `set` 和 `binding` 对不对得上，清清楚楚。

**怎么防止补丁出错或失效？**

- **有 `spirv-val` 时**：先拿原生输出跑一次 `spirv-val --target-env vulkan1.3`，只有被 `VUID-04680` 拒掉的模块才打补丁，打完补丁必须再重跑一次 `spirv-val`；如果依然不过，直接让构建失败报错。
- **没有 `spirv-val` 的机器**：降级为全部模块无条件打补丁并打印 `cargo:warning` 警告，合法性检查留给运行期的 Vulkan 验证层在 `vkCreateShaderModule` 时把关。
- **别轻信“驱动不报错就是对的”**：我们专门做过反例实验，把缺 capability 的非法模块直接拿去建管线，显卡驱动居然返回了成功，只有验证层报了错。所以构建期的 `spirv-val` 检查绝不能省。
- **着色器声明和设备特性必须成对出现**：SPIR-V 里声明的 `RuntimeDescriptorArray` capability，必须和创建 Vulkan 逻辑设备时开启的 `runtimeDescriptorArray` 特性位一一对应。`VUID-08740` 守着这条边界：着色器声明了但设备没开特性，验证层报错；设备开了特性但着色器漏声明，`spirv-val` 报错。

有人会问：既然定长数组 `binding_array<T, N>` 不打补丁就原生合法，为什么不用定长？因为一旦写死容量 `N`，以后想把贴图上限从 1024 扩到 4096 就得改着色器源码重新编译；用不定长数组可以把描述符容量和着色器彻底解耦。配合构建期确定性补丁和双重校验，不定长数组更省心，定长数组则作为补丁万一失效时的保底退路。

![WGSL 到 SPIR-V 的翻译链与 capability 补丁落点](../_assets/wgsl-naga-spv-capability-patch.png)

## 3. 写 WGSL 时必须记住的五个语言事实

下面五条都是在 naga `30.0.1` 上实测确认的行为，以后升级版本时需要重新验证：

- **没有内建的 `inverse()`（矩阵求逆）函数**。遇到非均匀缩放时，法线变换需要乘模型矩阵左上角 3×3 部分的逆转置矩阵。退一步看数学目的：着色器最终要的是 `normalize(逆转置 * n)`，而逆转置矩阵 $(M^{-1})^T$ 和它的代数余子式矩阵（cofactor 矩阵）之间只差一个标量系数“行列式的倒数”，一做归一化这个标量就消掉了。所以根本不需要求逆、也不需要做除法，每个顶点只要 9 次乘法、6 次减法就能算出完全正确的法线，稳稳扛住非均匀缩放（退化到行列式为 0 的压扁模型不在正常资产范围内）。
- **代码块结尾不能像 Rust 那样省略 `return` 和分号**。在 Rust 里函数最后一行写个表达式就能当返回值，搬进 WGSL 直接是语法错误——WGSL 要求每条语句必须加分号，返回值必须显式写 `return`。裸报错通常只扔一句 `expected ';'` 连行号都没有，所以在 `build.rs` 里把解析和校验报错接上了 `emit_to_string_with_path`，出错时能直接打出展开文件和精确行列号。
- **纹理和采样器必须分开绑定**。WGSL 没有 GLSL 那种把纹理和采样器绑在一起的 `sampler2D`（combined sampler），`texture_2d` 和 `sampler` 永远占两个独立的 binding。好处也很明显：几十张贴图如果采样参数相同，可以共用同一个采样器槽位，顺手去重。
- **push constant 写在 `var<immediate>` 地址空间**。push constant（随绘制命令直接塞进管线的小块高速常量，不同于存在显存里的 UBO 常量缓冲）在 naga 里对应 `var<immediate>`。不过 naga 校验器的可选能力默认是关着的，必须在 `build.rs` 里逐项显式勾选：`IMMEDIATES`、`TEXTURE_AND_SAMPLER_BINDING_ARRAY`、`TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING`，以及后来为内联光追加上的 `RAY_QUERY`。
- **不用手写 `NonUniform` 标注**。WGSL 语法里没有 GLSL 的 `nonuniformEXT(...)`，naga 会在校验阶段自己做一致性分析（uniformity analysis）：一旦发现绑定数组的下标在同一个并行线程组里可能各不相同，就会自动给对应的纹理/采样器访问补上 `NonUniform` 装饰，并连带声明 `ShaderNonUniform` capability。

## 4. 屏幕空间导数（`dpdx`/`dpdy`）不能放进非一致分支

着色器里的 `dpdx`、`dpdy`（求某个变量在屏幕上相邻像素之间的变化率）不是凭空算出来的，而是靠硬件按 **2×2 quad**（GPU 执行片元着色器时固定把相邻 2×2 共 4 个像素捆成一组同步推进）互相做减法求出来的。

如果在 `if` 分支里调用 `dpdx`/`dpdy`，而且同一组 2×2 像素里有的进了 `if`、有的没进，没进分支的像素线程在硬件上会被拉成辅助调用（helper invocation），算出来的导数就会分歧甚至出错。WGSL 规范明确规定，导数内建函数必须在一致控制流（所有线程走同一路径）里调用，否则结果未定义。

最容易踩中这条的场景就是**法线贴图**：很多时候我们用世界坐标和 UV 的屏幕导数叉乘，现场推导出切线空间基（TBN）。如果你先写了 `if (has_normal_map)`，再把 TBN 推导塞进这个 `if` 里面，在贴图边界或不同材质交界处就会触发非一致控制流。正确写法是把 TBN 推导整体提到 `if` 外面无条件算好，`if` 分支里只做采样法线贴图并扰动法线这一步。顺带还要防一种退化情况：当平铺 UV 恰好踩在整数接缝上、导数为 0 时，直接对零向量做 `inverseSqrt` 会爆出 `NaN`（非数字）让画面出现黑斑；把退化的切线和副切线列清零，最后做安全归一化，就能平滑回退到原始几何法线。

## 5. WGSL 没有 `#include`，我们在构建期做了 `// #import` 预展开

标准 WGSL 没有类似 C 语言的 `#include`，没法直接复用公共结构体和工具函数。项目最早期只能把公共代码复制到各个着色器里再靠注释提醒同步，但文件一多，改一处漏一处几乎是必然的。

解法放在了 `ash_renderer/build.rs` 里，不动任何编译器代码：只要着色器里独占一行写了 `// #import <name>`，构建脚本就自动去 `shaders/common/<name>.wgsl` 把对应文件内容递归展开进来。遇到找不到片段或循环引用直接报错中止构建，同一个入口着色器里同一个片段最多只展开一次。

这套机制守两条简单规矩：

- **公共片段里只放结构体、常量和函数**，绝不放 `@group` / `@binding` 声明——因为同一份资源在不同着色器入口里分配到的 `set` 或 `binding` 编号可能不一样，绑定声明留在各自入口文件里最清楚。
- **展开后的完整文件会落盘到 `OUT_DIR/<stem>.expanded.wgsl`**（`OUT_DIR` 是 Cargo 给构建脚本分配的临时输出目录），naga 报错给出的行号指的就是这份展开文件，排查语法错误时直接打开它定位就行。

为了验证纯文本预展开不会悄悄改变编译结果，我们在 3.3 段刚上线这套机制时用 `spirv-dis`（SPIR-V 反汇编工具）把展开前后的 23 个 `.spv` 文件逐一比对了一遍，所有绑定编号和结构体成员偏移完全一致，当时 10 个公共片段直接把着色器总行数从 3624 行压到了 2842 行。如今项目里的着色器已经长到了 **88 个 `.wgsl` 文件**（包含 `shaders/common/` 下 **27 个公共片段**和各子目录下 **61 个入口着色器**），`// #import` 预展开依然零改动地稳稳撑着整棵着色器树。

![#import 预展开方案：构建期递归展开与前后比对验证](../_assets/wgsl-import-preexpand.png)

## 6. Rust 与 WGSL 的结构体对齐：别只信 `#[repr(C)]`，靠构建期三方核对

跨 CPU（Rust）和 GPU（WGSL）传结构体时，最隐蔽的坑就是**内存对齐不一致**。

按 WGSL 的布局规则，`vec3<u32>` 虽然只占 12 字节，但它的**对齐要求是 16 字节**，塞进结构体里当作普通字段或者末尾补齐（尾垫），会把后面的偏移量乃至整个结构体的步长一并撑大。我们早期就踩过一个经典案例：当时材质记录在宿主端打包成 64 字节，WGSL 末尾顺手用了一个 `vec3<u32>` 做补齐，结果 naga 算出来的结构体跨度（span）变成了 80 字节——放在存储缓冲数组里，从第 1 号材质开始后面所有记录的读取位置全错位了！（现行材质记录因为新增了 `emissive: vec4f` 已正式扩为 80 字节，仍严格使用标量 `u32` 对齐。）反过来也一样：Rust 里裸写 `[f32; 4]` 的对齐只有 4 字节，放进 `#[repr(C)]` 结构体里，可能把本该对齐到 80 字节处的 16 字节字段错误地排在 72 字节处。

由此得出两条铁律：

- **只加 `#[repr(C)]` 并不能保证 Rust 和 WGSL 布局一致**。Rust 侧的镜像结构体必须使用显式 16 字节对齐的类型（如 `Mat4`、`Vec4`）或手动核对偏移量。
- **结构体末尾补齐永远只用标量 `u32`**，绝不用 `vec3` 或 `vec4`。

为了不靠人眼盯着字节数，本仓库用三方互证把检查提前到了编译期：

1. **Rust 侧静态断言**：用 `offset_of!` 和 `size_of` 在编译期锁死镜像结构体每个字段的偏移和总大小，并配套单元测试验证打包逻辑。
2. **构建脚本 `HOST_LAYOUT_GATE` 自动验收**：`ash_renderer/build.rs` 里登记了一份包含 **34 个跨端结构体**的核对表，每次编译 WGSL 时直接从 naga 解析出的类型信息里算出每个结构体的总大小（span）和每个具名字段的字节偏移，与宿主侧登记的常量逐项比对——只要有一处差了一个字节，构建当场报错，绝不拖到画面花屏才发现。
3. **管线布局同源**：Vulkan 创建管线布局时声明的 push constant 范围和 UBO 大小，与上述常量共用同一份定义。push constant 总大小还要同时满足硬件预算（例如早期 96 字节 ≤ Vulkan 规范最低保证 128 字节 ≤ 本机上限 256 字节）。

![跨端结构布局三方互证](../_assets/cross-side-layout-verification.png)

## 7. `build.rs` 踩过的六个实用细节

- **只写逐文件 `rerun-if-changed` 感知不到新增着色器**：Cargo 对逐文件声明只监控已有文件的内容改动，如果新加了一个 `.wgsl`，构建脚本根本不会重新跑，宿主代码的 `include_bytes!` 就会因为找不到新 `.spv` 而失败。做法是**目录级声明和逐文件声明同时写**：目录级声明负责捕捉文件增删，逐文件声明（包含每个被 `#import` 展开的公共片段）负责精确触发重编。
- **把定位体验做成构建脚本的一部分**：只要解析或校验出错，panic 信息必须附带 `emit_to_string_with_path` 渲染出的源码摘录和精确行列号，直接指向 `OUT_DIR` 里的 `.expanded.wgsl`。
- **把 Y 轴翻转固定在编译器输出层**：全管线采用正高度 viewport，靠的是 naga 的 SPIR-V 写出器给 `@builtin(position)` 注入的坐标空间调整（`WriterFlags::ADJUST_COORDINATE_SPACE`）。尽管默认值已经开了这个标志位，我们依然在 `build.rs` 里显式 `.insert(...)` 写出来，防止以后升级 naga 时默认值变化导致整个画面上下颠倒。遇到坐标方向争议时，直接画一个已知坐标的测试图形实测最靠谱，不要只凭文档互相转述。
- **编译期自动生成着色器 ABI 表**：naga 校验完每个入口点后，`build.rs` 会顺手把该入口真正读写到的所有 `set`、`binding`、描述符类型、数组形态、push 大小以及片元颜色输出个数反射出来，生成 `OUT_DIR/shader_abi.rs`（每个着色器对应一个静态项，连 `.spv` 字节数组也挂在上面，由 `ash_renderer/src/render/core/binding/shader_abi.rs` 统一引入）。宿主创建管线前直接拿它和管线声明逐项核对——声明了却没用到的绑定不会进表，避免误报。
- **`spirv-val` 查找与日志安静原则**：优先查 `VULKAN_SDK` 环境变量，找不到再回退默认安装路径，并加上 `rerun-if-env-changed=VULKAN_SDK`。平时正常的编译输出走标准错误流（被 Cargo 静默收纳），只有像“缺 `spirv-val` 降级”这样的真异常才打 `cargo:warning`，不污染日常构建日志。
- **构建脚本里直接 `panic` 就是正常的报错方式**：`build.rs` 运行在编译期，编译着色器失败就应该立刻 `panic` 中断构建并打印完整错误链，运行期代码的“禁止 `panic`”规则不适用于构建脚本。

顺带提一个 Rust 侧编译期校验的小坑：为过程宏 `ash_macros` 跑 `ui_test` 做 compile-fail 测试时，如果过程宏依赖没有消费者构建目标，Cargo 会跳过它导致产物表为空而报错，补一个空的占位库目标就能解决（细节见 3.8.1 施工记录）。

## 8. 怎么稳妥落地新接口：先用小探针跑通，再把绑定表定死

上面这些补丁、自动装饰和偏移核对结论，都不是写完大把正式着色器后再边画边修摸出来的，而是靠一套叫**“先做最小探针、再定死绑定表”**的流程一次验证出来的。

所谓探针，就是在动工写正式着色器之前，先写一个极简的自含小例子（比如只绑两张贴图加索引，不建窗口、不建交换链，开着 Vulkan 验证层逐条查错），把整条链路跑通。四项验收缺一不可：

1. 显卡设备确实支持所需特性。
2. naga 编译成功。
3. 产物通过 `spirv-val` 校验。
4. 实际跑出来采样读到的像素值完全正确。

四关全过之后，把 `set` / `binding` / push 接口定死成一张冻结表：比如 `set 0` 的 `b0`/`b1` 是支持绑定后更新（`UPDATE_AFTER_BIND`）和部分槽位可空（`PARTIALLY_BOUND`）的不定长纹理与采样器数组，`set 1` 的 `b0` 是每帧 UBO，`var<immediate>` 承载 push constant。正式写着色器时严格照表写，不临时发明新约定。此后由“冻结表 + 跨端布局检查（第 6 节）+ 编译期 ABI 反射核对（第 7 节）”三层共同把关，绑定契约彻底变成编译期自动检查的硬规矩。

## 9. 以后升级 naga 时的复查清单

目前工具链里有不少细节绑定在 naga `30.0.1` 的具体行为上。将来准备升级 naga 版本时，先拿小探针把下面五项逐条测一遍，再合进正式管线：

| 当前绑定 `30.0.1` 的行为 | 升级时需要复查什么 |
|---|---|
| 输入前端不支持 HLSL | 是否新增了 `hlsl-in`（若有，HLSL 备用路线不再受限） |
| SPIR-V 后端不自动输出 `RuntimeDescriptorArray` | 原生产物是否已过 `spirv-val`（若已通过，可删掉补丁，词流扫描可验证） |
| WGSL 没有内建 `inverse()` | 新版本是否已支持（若支持，可评估是否保留更轻量的 cofactor 写法） |
| `ADJUST_COORDINATE_SPACE` 默认开启 | 确认显式开启后的 Y 轴朝向没变，画面没有上下颠倒 |
| `var<immediate>`、绑定数组、光追需手动开校验能力 | 检查 `Validator` 能力位枚举有无增删或改名 |

## 来源

- 本仓库代码：
  - `ash_renderer/Cargo.toml`（`naga = "=30.0.1"`，`wgsl-in` / `spv-out`）
  - `ash_renderer/build.rs`（`// #import` 预展开、capability 补丁、`spirv-val` 复验、34 项 `HOST_LAYOUT_GATE`、编译期 ABI 反射）
  - `ash_renderer/src/render/core/binding/shader_abi.rs`（消费构建期生成的 ABI 表）
- 历史选型与施工记录：
  - [选型记录：WGSL 源语言与 HLSL 备用路线](../../开发步骤/3-静态取数链路/3.3-贴图与bindless描述符/选型记录：WGSL源语言与HLSL备用路线.md)
  - [前置闸门施工记录：naga 小样例与 set-binding 表冻结](../../开发步骤/3-静态取数链路/3.3-贴图与bindless描述符/前置闸门施工记录：naga小样例与set-binding表冻结.md)
  - [描述符索引特性族：能力位全景、三层配套与限额双轨](../../开发步骤/3-静态取数链路/3.3-贴图与bindless描述符/描述符索引特性族：能力位全景、三层配套与限额双轨.md)
  - [3.4.1～3.4.5 管线与绘制施工记录](../../开发步骤/3-静态取数链路/3.4-管线与绘制/3.4.1-3.4.5-管线与绘制施工记录：正式着色器、图形管线与DrawList同帧消费.md)
  - [8.2.3 光照累积 pass 施工记录](../../开发步骤/8-完整延迟渲染管线/8.2-FilamentBRDF与多光源/8.2.3-施工记录：光照累积pass照抄Filament.md)
  - [步骤 7-8 质量复盘](../../审查与复盘/步骤7-8质量复盘.md)
  - [3.8.1 system 标注宏施工记录](../../开发步骤/3-静态取数链路/3.8-system标注宏/3.8.1-system标注宏施工记录：透明标注与编译期校验.md)

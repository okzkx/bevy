//! 宿主构建脚本：仅配置 MSVC 主线程栈保留大小。
//!
//! 全部 `.wgsl` 着色器已转为纯外部运行期资产（启动按内容哈希缓存并行加载 + 运行期热重载），
//! 不在构建期扫描、编译或静态内嵌任何着色器。

fn main() {
    // 显式只监听构建脚本自身：缺省无 rerun-if-changed 时 Cargo 会扫描整个包目录，
    // 导致修改任意外部 .wgsl 仍触发构建脚本与全仓重编。
    println!("cargo:rerun-if-changed=build.rs");

    // 坑：MSVC 默认主线程栈 1MB 不够 init 链（Context::new 的 ash 枚举 + InitChain）的
    // 栈深，会稳定栈溢出，主线程栈保留提到 16MB（Rust 子线程默认 2MB 不受影响）。
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/STACK:16777216");
    }
}

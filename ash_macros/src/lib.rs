//! `#[system]`：Bevy 系统函数的透明标注宏。
//!
//! 给会被 `add_systems` 注册的函数打阅读路标，并在编译期钉住"系统"的语法铁律。
//! 函数本体原样保留，`add_systems` 调用点与运行时行为一概不变。
//!
//! 校验项（语法级铁律）：
//! - 只能标注函数；
//! - 不能带 `self`——Bevy 的 `System` 无业务 self，状态走 `Local`/`Resource`；
//!   带 self 的函数永远变不成 system，但编译器要到 `add_systems` 调用点才报
//!   trait 不匹配且信息难读，这里提前到标注点拒绝。
//!
//! 边界：只解析函数头（属性、可见性、签名）而不解析函数体内部语句，避免函数体编写中途的
//! 语法错误被宏吞掉或破坏 IDE 补全；参数签名合法性仍由 `add_systems` 调用点的 trait 检查裁决。

use proc_macro::TokenStream;
use proc_macro2::{Delimiter, Group, TokenStream as TokenStream2};
use quote::ToTokens;
use syn::parse::{Parse, ParseStream};
use syn::{Abi, Attribute, Signature, Token, Visibility};

#[proc_macro_attribute]
pub fn system(attr: TokenStream, item: TokenStream) -> TokenStream {
    system_impl(attr.into(), item.into())
}

fn system_impl(attr: TokenStream2, item: TokenStream2) -> TokenStream {
    // 参数位预留作元数据扩展；静默吞掉会变成"看着生效、没人读取"的失真标注
    if !attr.is_empty() {
        return err(attr, "#[system] 暂不支持参数");
    }
    let head = match syn::parse2::<FnHead>(item.clone()) {
        Ok(head) => head,
        Err(parse_err) => {
            if head_has_fn_keyword(item.clone()) {
                // 确实是函数，但签名自身存在语法错误：透传真实语法报错定位
                return parse_err.to_compile_error().into();
            }
            return err(item, "#[system] 只能标注函数");
        }
    };
    if head.sig.receiver().is_some() {
        return err(
            item,
            "#[system] 不能标注带 self 的方法：Bevy 的 System 无业务 self，状态走 Local/Resource",
        );
    }
    item.into()
}

/// 轻量函数头解析器：仅解析外部属性、可见性、可选 `default`、签名与未展开的 `{ ... }` 块。
struct FnHead {
    sig: Signature,
}

impl Parse for FnHead {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let _attrs = input.call(Attribute::parse_outer)?;
        let _vis: Visibility = input.parse()?;
        let _defaultness: Option<Token![default]> = input.parse()?;
        let sig: Signature = input.parse()?;
        // 不解析函数体内部语句，只消费顶层花括号（或 trait/extern 声明末尾分号）
        let body: Group = input.parse()?;
        if body.delimiter() != Delimiter::Brace {
            return Err(syn::Error::new(body.span(), "期望函数体 `{ ... }`"));
        }
        if !input.is_empty() {
            return Err(input.error("函数体后出现多余记号"));
        }
        Ok(Self { sig })
    }
}

/// 粗判头部前导修饰符之后是否紧跟 `fn` 关键字，用于区分“标注在非函数上”与“函数签名语法有误”。
fn head_has_fn_keyword(item: TokenStream2) -> bool {
    struct PrefixCheck(bool);
    impl Parse for PrefixCheck {
        fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
            let _ = input.call(Attribute::parse_outer);
            let _ = input.parse::<Visibility>();
            let _ = input.parse::<Option<Token![default]>>();
            let _ = input.parse::<Option<Token![const]>>();
            let _ = input.parse::<Option<Token![async]>>();
            let _ = input.parse::<Option<Token![unsafe]>>();
            let _ = input.parse::<Option<Abi>>();
            let is_fn = input.peek(Token![fn]);
            // 丢弃剩余 token 防止 syn 报“未消费完”
            let _ = input.parse::<TokenStream2>();
            Ok(Self(is_fn))
        }
    }
    syn::parse2::<PrefixCheck>(item).is_ok_and(|c| c.0)
}

fn err(span_source: impl ToTokens, message: &str) -> TokenStream {
    syn::Error::new_spanned(span_source, message)
        .to_compile_error()
        .into()
}

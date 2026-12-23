//! JS 脚本执行：内置 AutoClickKey 类（sendKey / delay）
use crate::hook::shared;
use crate::keys;
use boa_engine::{js_string, object::ObjectInitializer, Context, JsValue, NativeFunction, Source};

pub fn run_script(path: &str) -> Result<(), String> {
    let code = std::fs::read_to_string(path).map_err(|e| format!("读取脚本失败 {}: {}", path, e))?;
    eval_script(&code)
}

pub fn eval_script(code: &str) -> Result<(), String> {
    let mut ctx = Context::default();
    register_api(&mut ctx).map_err(|e| format!("初始化脚本环境失败: {}", e))?;
    ctx.eval(Source::from_bytes(code))
        .map(|_| ())
        .map_err(|e| format!("脚本错误: {}", e))
}

fn send_key_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, args, ctx| {
        let text = match args.first() {
            Some(v) if !v.is_undefined() && !v.is_null() => v.to_string(ctx)?.to_std_string_escaped(),
            _ => String::new(),
        };
        let ops = keys::parse_sequence(&text);
        keys::execute(&ops, &shared().stop);
        Ok(JsValue::undefined())
    })
}

fn delay_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, args, ctx| {
        let ms = match args.first() {
            Some(v) if !v.is_undefined() && !v.is_null() => v.to_number(ctx)?,
            _ => 0.0,
        };
        let ms = if ms.is_finite() && ms > 0.0 { ms as u64 } else { 0 };
        keys::sleep_stop(ms, &shared().stop);
        Ok(JsValue::undefined())
    })
}

fn register_api(ctx: &mut Context) -> Result<(), String> {
    // AutoClickKey 构造函数：new AutoClickKey() 返回带 sendKey / delay 方法的对象
    let ctor = NativeFunction::from_copy_closure(|_this, _args, ctx| {
        let obj = ObjectInitializer::new(ctx)
            .function(send_key_fn(), js_string!("sendKey"), 1)
            .function(delay_fn(), js_string!("delay"), 1)
            .build();
        Ok(obj.into())
    });
    ctx.register_global_callable(js_string!("AutoClickKey"), 0, ctor)
        .map_err(|e| e.to_string())?;

    // 同时支持静态调用：AutoClickKey.sendKey(...) / AutoClickKey.delay(...)
    let g = ctx.global_object();
    if let Ok(f) = g.get(js_string!("AutoClickKey"), ctx) {
        if let Some(fobj) = f.as_object() {
            let methods = ObjectInitializer::new(ctx)
                .function(send_key_fn(), js_string!("sendKey"), 1)
                .function(delay_fn(), js_string!("delay"), 1)
                .build();
            if let Ok(sk) = methods.get(js_string!("sendKey"), ctx) {
                let _ = fobj.set(js_string!("sendKey"), sk, false, ctx);
            }
            if let Ok(dl) = methods.get(js_string!("delay"), ctx) {
                let _ = fobj.set(js_string!("delay"), dl, false, ctx);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_instance() {
        eval_script("const a = new AutoClickKey(); a.delay(10); a.sendKey('');").unwrap();
    }

    #[test]
    fn test_static_call() {
        eval_script("AutoClickKey.delay(5); AutoClickKey.sendKey('');").unwrap();
    }

    #[test]
    fn test_syntax_error() {
        assert!(eval_script("this is not js").is_err());
    }

    #[test]
    fn test_runtime_error() {
        assert!(eval_script("null.foo()").is_err());
    }
}

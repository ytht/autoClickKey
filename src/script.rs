//! JS 脚本执行：内置 AutoClickKey 类（sendKey / delay / 鼠标与取色方法）
use crate::hook::shared;
use crate::keys;
use boa_engine::{
    js_string, object::ObjectInitializer, Context, JsObject, JsString, JsValue, NativeFunction,
    Source,
};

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

fn num_arg(args: &[JsValue], idx: usize, ctx: &mut Context) -> f64 {
    match args.get(idx) {
        Some(v) if !v.is_undefined() && !v.is_null() => v.to_number(ctx).unwrap_or(0.0),
        _ => 0.0,
    }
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
        let ms = num_arg(args, 0, ctx);
        let ms = if ms.is_finite() && ms > 0.0 { ms as u64 } else { 0 };
        keys::sleep_stop(ms, &shared().stop);
        Ok(JsValue::undefined())
    })
}

fn move_to_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, args, ctx| {
        let x = num_arg(args, 0, ctx) as i32;
        let y = num_arg(args, 1, ctx) as i32;
        keys::move_to(x, y);
        Ok(JsValue::undefined())
    })
}

fn left_click_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, _args, _ctx| {
        keys::mouse_click(false, &shared().stop);
        Ok(JsValue::undefined())
    })
}

fn right_click_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, _args, _ctx| {
        keys::mouse_click(true, &shared().stop);
        Ok(JsValue::undefined())
    })
}

fn get_pos_x_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, _args, _ctx| Ok(JsValue::from(keys::get_pos().0 as f64)))
}

fn get_pos_y_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, _args, _ctx| Ok(JsValue::from(keys::get_pos().1 as f64)))
}

fn get_pos_color_fn() -> NativeFunction {
    NativeFunction::from_copy_closure(|_this, _args, _ctx| {
        Ok(JsValue::from(JsString::from(keys::get_pos_color())))
    })
}

const API_NAMES: [&str; 8] = [
    "sendKey",
    "delay",
    "moveTo",
    "leftClick",
    "rightClick",
    "getPosX",
    "getPosY",
    "getPosColor",
];

fn api_object(ctx: &mut Context) -> JsObject {
    ObjectInitializer::new(ctx)
        .function(send_key_fn(), js_string!("sendKey"), 1)
        .function(delay_fn(), js_string!("delay"), 1)
        .function(move_to_fn(), js_string!("moveTo"), 2)
        .function(left_click_fn(), js_string!("leftClick"), 0)
        .function(right_click_fn(), js_string!("rightClick"), 0)
        .function(get_pos_x_fn(), js_string!("getPosX"), 0)
        .function(get_pos_y_fn(), js_string!("getPosY"), 0)
        .function(get_pos_color_fn(), js_string!("getPosColor"), 0)
        .build()
}

fn register_api(ctx: &mut Context) -> Result<(), String> {
    // AutoClickKey 构造函数：new AutoClickKey() 返回带全部方法的对象
    let ctor = NativeFunction::from_copy_closure(|_this, _args, ctx| Ok(api_object(ctx).into()));
    ctx.register_global_callable(js_string!("AutoClickKey"), 0, ctor)
        .map_err(|e| e.to_string())?;

    // 同时支持静态调用：AutoClickKey.sendKey(...) / AutoClickKey.delay(...) 等
    let g = ctx.global_object();
    if let Ok(f) = g.get(js_string!("AutoClickKey"), ctx) {
        if let Some(fobj) = f.as_object() {
            let methods = api_object(ctx);
            for name in API_NAMES {
                if let Ok(v) = methods.get(JsString::from(name), ctx) {
                    let _ = fobj.set(JsString::from(name), v, false, ctx);
                }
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
    fn test_mouse_api() {
        eval_script(
            r##"
            const a = new AutoClickKey();
            const x = a.getPosX();
            const y = a.getPosY();
            if (typeof x !== "number" || typeof y !== "number") throw new Error("坐标不是数字");
            a.moveTo(x, y);
            const c = a.getPosColor();
            if (typeof c !== "string") throw new Error("颜色不是字符串");
            if (c.length !== 0 && (c.length !== 7 || c[0] !== "#")) throw new Error("颜色格式错误: " + c);
            if (typeof a.leftClick !== "function" || typeof a.rightClick !== "function") throw new Error("缺少点击方法");
            if (typeof AutoClickKey.moveTo !== "function") throw new Error("静态方法缺失");
            if (typeof AutoClickKey.getPosColor !== "function") throw new Error("静态方法缺失");
        "##,
        )
        .unwrap();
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

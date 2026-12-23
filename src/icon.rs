//! 程序图标：圆角蓝色方块 + 白色字母 A（纯代码绘制，4x 超采样抗锯齿）
use eframe::egui;

pub fn make_icon(size: u32) -> egui::IconData {
    let ss = 4u32;
    let n = (size * ss) as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0f32; 4]; // r*a, g*a, b*a, a
            for sy in 0..ss {
                for sx in 0..ss {
                    let fx = (x * ss + sx) as f32 / n;
                    let fy = (y * ss + sy) as f32 / n;
                    let (r, g, b, a) = sample(fx, fy);
                    acc[0] += r * a;
                    acc[1] += g * a;
                    acc[2] += b * a;
                    acc[3] += a;
                }
            }
            let cnt = (ss * ss) as f32;
            let a = acc[3] / cnt;
            let (r, g, b) = if acc[3] > 0.0 {
                (acc[0] / acc[3], acc[1] / acc[3], acc[2] / acc[3])
            } else {
                (0.0, 0.0, 0.0)
            };
            let i = ((y * size + x) * 4) as usize;
            rgba[i] = (r * 255.0) as u8;
            rgba[i + 1] = (g * 255.0) as u8;
            rgba[i + 2] = (b * 255.0) as u8;
            rgba[i + 3] = (a * 255.0) as u8;
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

fn sample(x: f32, y: f32) -> (f32, f32, f32, f32) {
    if !in_round_rect(x, y, 0.02, 0.02, 0.98, 0.98, 0.20) {
        return (0.0, 0.0, 0.0, 0.0);
    }
    // 白色字母 A：两条斜线 + 一条横线
    let w = 0.044;
    let d1 = dist_seg(x, y, 0.28, 0.82, 0.50, 0.18);
    let d2 = dist_seg(x, y, 0.72, 0.82, 0.50, 0.18);
    let d3 = dist_seg(x, y, 0.355, 0.62, 0.645, 0.62);
    if d1 < w || d2 < w || d3 < w {
        return (1.0, 1.0, 1.0, 1.0);
    }
    // 蓝色竖向渐变背景
    let top = (0.20, 0.50, 0.98);
    let bottom = (0.10, 0.30, 0.82);
    let t = ((y - 0.02) / 0.96).clamp(0.0, 1.0);
    (
        top.0 + (bottom.0 - top.0) * t,
        top.1 + (bottom.1 - top.1) * t,
        top.2 + (bottom.2 - top.2) * t,
        1.0,
    )
}

fn in_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn dist_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    (dx * dx + dy * dy).sqrt()
}

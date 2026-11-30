//! 托盘 / 品牌图标（程序内绘制，不依赖外部资源文件）。
//!
//! 设计意图：用一个「圆角方 + 终端提示符 `>_`」表达 *shell*，
//! 而不是字母 X —— 字母 X 在系统里几乎等同于「关闭 / 错误」，容易误读。
//!
//! 几何按 32×32 设计稿描述，渲染时用 4× 超采样再降采样，保证 16/24/32 px 下边缘平滑。

const DESIGN: f32 = 32.0;
/// 超采样倍数：每个输出像素取 4×4 个样本。
const SS: u32 = 4;

/// 圆角方背景（设计稿坐标）。
const BG_X0: f32 = 1.4;
const BG_Y0: f32 = 1.4;
const BG_X1: f32 = 30.6;
const BG_Y1: f32 = 30.6;
const BG_RADIUS: f32 = 8.0;

/// 品牌渐变（上浅下深）。
const BG_TOP: [u8; 3] = [0x40, 0x7D, 0xF7];
const BG_BOTTOM: [u8; 3] = [0x1D, 0x4A, 0xD6];

/// 终端提示符笔画宽度（设计稿单位）。
const STROKE: f32 = 3.2;

/// 渲染指定边长的 RGBA 图标（长度 = size * size * 4）。
pub fn rgba(size: u32) -> Vec<u8> {
    let size = size.clamp(8, 256);
    let hi = size * SS;
    let scale = hi as f32 / DESIGN;
    let mut big = vec![0u8; (hi * hi * 4) as usize];

    for y in 0..hi {
        for x in 0..hi {
            let px = (x as f32 + 0.5) / scale;
            let py = (y as f32 + 0.5) / scale;
            if let Some((r, g, b)) = sample(px, py) {
                let i = ((y * hi + x) * 4) as usize;
                big[i] = r;
                big[i + 1] = g;
                big[i + 2] = b;
                big[i + 3] = 255;
            }
        }
    }

    downsample(&big, hi, size)
}

/// 构造可直接交给 `tray-icon` 的图标。
pub fn tray_icon(size: u32) -> tray_icon::Icon {
    tray_icon::Icon::from_rgba(rgba(size), size, size).expect("内嵌图标参数恒定合法")
}

/// 返回设计稿坐标 `(px, py)` 处的颜色；透明像素返回 `None`。
fn sample(px: f32, py: f32) -> Option<(u8, u8, u8)> {
    if rounded_rect_sdf(px, py, BG_X0, BG_Y0, BG_X1, BG_Y1, BG_RADIUS) >= 0.0 {
        return None;
    }

    // 对角渐变 + 左上角柔光，避免纯色块显得死板。
    let t = ((px / DESIGN) * 0.55 + (py / DESIGN) * 0.45).clamp(0.0, 1.0);
    let mut c = [
        lerp_u8(BG_TOP[0], BG_BOTTOM[0], t),
        lerp_u8(BG_TOP[1], BG_BOTTOM[1], t),
        lerp_u8(BG_TOP[2], BG_BOTTOM[2], t),
    ];
    let glow = {
        let dx = px - 8.0;
        let dy = py - 6.0;
        (1.0 - (dx * dx + dy * dy).sqrt() / 30.0).clamp(0.0, 1.0) * 0.20
    };
    lighten(&mut c, glow);

    // 内侧 1px 顶部高光：只在图标上半部出现，像一块玻璃盖。
    let inner = rounded_rect_sdf(
        px,
        py,
        BG_X0 + 0.9,
        BG_Y0 + 0.9,
        BG_X1 - 0.9,
        BG_Y1 - 0.9,
        BG_RADIUS - 0.9,
    );
    if (-1.0..0.0).contains(&inner) && py < DESIGN * 0.5 {
        lighten(&mut c, 0.14);
    }

    // 终端提示符：`>` + `_`。
    let half = STROKE / 2.0;
    let d = segment_distance(px, py, 9.2, 10.8, 15.2, 16.0)
        .min(segment_distance(px, py, 15.2, 16.0, 9.2, 21.2))
        .min(segment_distance(px, py, 17.8, 21.2, 22.8, 21.2));
    if d <= half {
        return Some((0xFF, 0xFF, 0xFF));
    }

    Some((c[0], c[1], c[2]))
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn lighten(c: &mut [u8; 3], amount: f32) {
    for v in c.iter_mut() {
        *v = (*v as f32 + (255.0 - *v as f32) * amount)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
}

/// 圆角矩形的有符号距离（< 0 在内部）。
fn rounded_rect_sdf(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = (x1 - x0) * 0.5 - r;
    let hy = (y1 - y0) * 0.5 - r;
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// 点到线段的距离（用于圆头笔画）。
fn segment_distance(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    };
    let dx = wx - vx * t;
    let dy = wy - vy * t;
    (dx * dx + dy * dy).sqrt()
}

/// 4× 盒式降采样。按 alpha 加权平均 RGB，避免透明边缘出现黑边。
fn downsample(src: &[u8], hi: u32, size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let n = SS * SS;
    for y in 0..size {
        for x in 0..size {
            let (mut a, mut r, mut g, mut b) = (0u32, 0u32, 0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let i = (((y * SS + sy) * hi + (x * SS + sx)) * 4) as usize;
                    let pa = src[i + 3] as u32;
                    a += pa;
                    r += src[i] as u32 * pa;
                    g += src[i + 1] as u32 * pa;
                    b += src[i + 2] as u32 * pa;
                }
            }
            let o = ((y * size + x) * 4) as usize;
            out[o + 3] = (a / n) as u8;
            if a > 0 {
                out[o] = (r / a) as u8;
                out[o + 1] = (g / a) as u8;
                out[o + 2] = (b / a) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(img: &[u8], size: u32, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let i = ((y * size + x) * 4) as usize;
        (img[i], img[i + 1], img[i + 2], img[i + 3])
    }

    #[test]
    fn icon_has_transparent_corners_and_solid_body() {
        let img = rgba(32);
        assert_eq!(img.len(), 32 * 32 * 4);
        assert_eq!(pixel(&img, 32, 0, 0).3, 0, "左上角应透明");
        assert_eq!(pixel(&img, 32, 31, 31).3, 0, "右下角应透明");
        assert_eq!(pixel(&img, 32, 16, 2).3, 255, "上边缘内应不透明");
        assert_eq!(pixel(&img, 32, 4, 4).3, 255, "圆角内应不透明");
    }

    #[test]
    fn icon_is_blue_with_white_prompt() {
        let img = rgba(32);

        // 背景（左侧空白处）应偏蓝。
        let (r, _g, b, a) = pixel(&img, 32, 6, 16);
        assert_eq!(a, 255);
        assert!(b > r + 60, "背景应为品牌蓝，实际 r={r} b={b}");

        // `>` 笔画与 `_` 笔画内部应是纯白（边缘会有抗锯齿过渡，另行验证）。
        for (x, y) in [(13, 14), (20, 21)] {
            let (r, g, b, a) = pixel(&img, 32, x, y);
            assert_eq!(a, 255);
            assert!(
                r > 230 && g > 230 && b > 230,
                "({x},{y}) 应为白色提示符，实际 {r},{g},{b}"
            );
        }
    }

    #[test]
    fn icon_does_not_look_like_an_x() {
        // 原图标是两条贯穿圆心的斜线（X）。新图标只在中间画一段 `>_`：
        // 上方中轴、左下角、右上角都应是背景色，而不是对称的白色交叉。
        let img = rgba(32);
        let top_mid = pixel(&img, 32, 16, 5);
        assert!(top_mid.2 > top_mid.0, "上半中轴不应出现白色斜线");
        let bottom_left = pixel(&img, 32, 6, 25);
        assert!(bottom_left.0 < 120, "左下不应有白色笔画");
        let top_right = pixel(&img, 32, 27, 6);
        assert!(top_right.0 < 160, "右上不应有白色笔画");
    }

    #[test]
    fn eyebrow_size_renders() {
        let img = rgba(16);
        assert_eq!(img.len(), 16 * 16 * 4);
        // 图标边长 16 时提示符仍有可辨认的白色像素。
        let white = img
            .chunks_exact(4)
            .filter(|p| p[3] == 255 && p[0] > 230 && p[1] > 230 && p[2] > 230)
            .count();
        assert!(white >= 6, "16px 图标应有提示符笔画，实际白色像素 {white}");
    }
}

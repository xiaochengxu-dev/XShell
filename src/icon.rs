//! 托盘 / 品牌图标（程序内绘制，不依赖外部资源文件）。
//!
//! 设计意图：用一个「圆角方 + 终端提示符 `>_`」表达 *shell*，
//! 而不是字母 X —— 字母 X 在系统里几乎等同于「关闭 / 错误」，容易误读。
//!
//! 口径与「匣」家族（墨匣 / 音匣 / 云匣 / XUI）一致：32 网格、圆角 7、
//! 单一实色底 `#FF7A45`、深墨 `#14161A` 单色图形、笔画 3.2 + 圆头端点、
//! 满画布（不留透明外边距）。壳靠 wordmark 区分，不靠另起一套图标材质。
//!
//! 这里是**唯一视觉源**：`assets/xshell.ico`、产品页 / 测试台用的 PNG、
//! 以及面板页头的内联 SVG 都由本文件同一组常量产出
//! （`cargo run --example gen_icon`、`svg_markup()`）。
//!
//! 几何按 32×32 设计稿描述，渲染时用 4× 超采样再降采样，保证 16/24/32 px 下边缘平滑。

const DESIGN: f32 = 32.0;
/// 超采样倍数：每个输出像素取 4×4 个样本。
const SS: u32 = 4;

/// 家族底色（品牌橙）与墨色。
const BG: [u8; 3] = [0xFF, 0x7A, 0x45];
const INK: [u8; 3] = [0x14, 0x16, 0x1A];

/// 圆角：家族口径 7/32（同墨匣 / 音匣 / 云匣 / XUI）。
const BG_RADIUS: f32 = 7.0;

/// 终端提示符笔画宽度（设计稿单位）；家族主笔画同为 3.2。
const STROKE: f32 = 3.2;

/// `>`：三段折线，圆头 + 圆角折点。
const CHEVRON: [(f32, f32); 3] = [(8.0, 10.4), (15.6, 16.0), (8.0, 21.6)];
/// `_`：与 `>` 右下对齐的一段横线。
const UNDERLINE: [(f32, f32); 2] = [(18.4, 21.6), (24.6, 21.6)];

/// 渲染指定边长的 RGBA 图标（长度 = size * size * 4）。
pub fn rgba(size: u32) -> Vec<u8> {
    render(size, true)
}

/// 同上的 maskable 变体：不切圆角（平台自己裁），图形仍在 40% 安全圈内。
/// 只有 `examples/gen_icon.rs` 用它出站点图，不进 exe 资源，所以 bin 里是死代码。
#[allow(dead_code)]
pub fn rgba_maskable(size: u32) -> Vec<u8> {
    render(size, false)
}

/// 构造可直接交给 `tray-icon` 的图标。
pub fn tray_icon(size: u32) -> tray_icon::Icon {
    tray_icon::Icon::from_rgba(rgba(size), size, size).expect("内嵌图标参数恒定合法")
}

/// 32 网格的品牌标 SVG（面板页头 / 关于页用）。与栅格图标共用同一组常量，不手抄第二份。
///
/// `xmlns` 不能省：这份 SVG 会被当成**独立文件**用（`xshell-test/site/icon.svg` 由
/// `<img src>` 加载、也进 manifest 的 icons）。内联进 HTML 时有没有它都行，但独立 SVG
/// 文档没有命名空间就解析成「未知元素」，浏览器显示成破图（2026-12-04 测试台踩过）。
pub fn svg_markup() -> String {
    let (ax, ay) = CHEVRON[0];
    let (bx, by) = CHEVRON[1];
    let (cx, cy) = CHEVRON[2];
    let (dx, dy) = UNDERLINE[0];
    let (ex, ey) = UNDERLINE[1];
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" aria-hidden="true">"#,
            r#"<rect width="32" height="32" rx="{radius}" fill="rgb({r},{g},{b})"/>"#,
            r#"<g fill="none" stroke="rgb({ir},{ig},{ib})" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round">"#,
            r#"<path d="M{ax} {ay} L{bx} {by} L{cx} {cy}"/>"#,
            r#"<path d="M{dx} {dy} L{ex} {ey}"/>"#,
            r#"</g></svg>"#,
        ),
        radius = BG_RADIUS,
        r = BG[0],
        g = BG[1],
        b = BG[2],
        ir = INK[0],
        ig = INK[1],
        ib = INK[2],
        stroke = STROKE,
        ax = ax,
        ay = ay,
        bx = bx,
        by = by,
        cx = cx,
        cy = cy,
        dx = dx,
        dy = dy,
        ex = ex,
        ey = ey,
    )
}

fn render(size: u32, rounded: bool) -> Vec<u8> {
    let size = size.clamp(8, 512);
    let hi = size * SS;
    let scale = hi as f32 / DESIGN;
    let mut big = vec![0u8; (hi * hi * 4) as usize];

    for y in 0..hi {
        for x in 0..hi {
            let px = (x as f32 + 0.5) / scale;
            let py = (y as f32 + 0.5) / scale;
            if let Some((r, g, b)) = sample(px, py, rounded) {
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

/// 返回设计稿坐标 `(px, py)` 处的颜色；透明像素返回 `None`。
fn sample(px: f32, py: f32, rounded: bool) -> Option<(u8, u8, u8)> {
    if rounded && rounded_rect_sdf(px, py, 0.0, 0.0, DESIGN, DESIGN, BG_RADIUS) >= 0.0 {
        return None;
    }

    if glyph_distance(px, py) <= STROKE / 2.0 {
        return Some((INK[0], INK[1], INK[2]));
    }

    Some((BG[0], BG[1], BG[2]))
}

/// 提示符 `>_` 到设计稿坐标的距离（圆头笔画 = 到线段的距离）。
fn glyph_distance(px: f32, py: f32) -> f32 {
    let (ax, ay) = CHEVRON[0];
    let (bx, by) = CHEVRON[1];
    let (cx, cy) = CHEVRON[2];
    let (dx, dy) = UNDERLINE[0];
    let (ex, ey) = UNDERLINE[1];
    segment_distance(px, py, ax, ay, bx, by)
        .min(segment_distance(px, py, bx, by, cx, cy))
        .min(segment_distance(px, py, dx, dy, ex, ey))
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
        assert_eq!(
            pixel(&img, 32, 16, 2).3,
            255,
            "上边缘内应不透明（满画布，不留外边距）"
        );
        assert_eq!(pixel(&img, 32, 4, 4).3, 255, "圆角内应不透明");
    }

    #[test]
    fn icon_is_brand_orange_with_ink_prompt() {
        let img = rgba(32);

        // 背景（左上角附近空白处）应是品牌橙，不是渐变蓝。
        let (r, g, b, a) = pixel(&img, 32, 5, 16);
        assert_eq!(a, 255);
        assert!(
            r > 230 && (100..=150).contains(&g) && b < 110,
            "背景应为品牌橙 #FF7A45，实际 {r},{g},{b}"
        );

        // `>` 折点与 `_` 笔画内部应是深墨（不透明、近黑）。
        for (x, y) in [(15, 16), (21, 21)] {
            let (r, g, b, a) = pixel(&img, 32, x, y);
            assert_eq!(a, 255);
            assert!(
                r < 60 && g < 60 && b < 70,
                "({x},{y}) 应为深墨提示符，实际 {r},{g},{b}"
            );
        }
    }

    #[test]
    fn icon_does_not_look_like_an_x() {
        // 原图标是两条贯穿圆心的斜线（X）。新图标只在中间画一段 `>_`：
        // 上方中轴、左下角、右上角都应是底色，而不是对称的深色交叉。
        let img = rgba(32);
        let top_mid = pixel(&img, 32, 16, 5);
        assert!(top_mid.0 > 200, "上半中轴不应出现笔画");
        let bottom_left = pixel(&img, 32, 6, 25);
        assert!(bottom_left.0 > 200, "左下不应有笔画");
        let top_right = pixel(&img, 32, 27, 6);
        assert!(top_right.0 > 200, "右上不应有笔画");
    }

    #[test]
    fn eyebrow_size_renders() {
        let img = rgba(16);
        assert_eq!(img.len(), 16 * 16 * 4);
        // 图标边长 16 时提示符仍有可辨认的墨色像素。
        let ink = img
            .chunks_exact(4)
            .filter(|p| p[3] == 255 && p[0] < 80 && p[1] < 80 && p[2] < 90)
            .count();
        assert!(ink >= 6, "16px 图标应有提示符笔画，实际墨色像素 {ink}");
    }

    #[test]
    fn maskable_variant_is_square() {
        // maskable：平台自己裁形状，不能自带透明圆角。
        let img = rgba_maskable(32);
        for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
            assert_eq!(pixel(&img, 32, x, y).3, 255, "({x},{y}) 应不透明");
        }
    }

    #[test]
    fn svg_markup_shares_the_same_geometry() {
        let svg = svg_markup();
        assert!(svg.contains("rx=\"7\""), "SVG 圆角应与栅格一致");
        assert!(svg.contains("rgb(255,122,69)"), "SVG 底色应为品牌橙");
        assert!(svg.contains("M8 10.4"), "SVG 提示符应来自同一组常量");
        // 独立 SVG 文件（测试台 `<img src>` / manifest icons）没有命名空间会被当成未知元素，
        // 浏览器直接显示破图。
        assert!(
            svg.contains(r#"xmlns="http://www.w3.org/2000/svg""#),
            "SVG 必须带 xmlns，否则作为图片文件加载会显示成破图"
        );
    }
}

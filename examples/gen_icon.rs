//! 把 `src/icon.rs` 的程序内图标渲染成 `assets/xshell.ico`（9 个尺寸，供 exe 资源使用），
//! 外加产品页 / 测试台 / manifest 用的 PNG 栅格与 SVG。
//!
//! 为什么生成而不是手画一张：图标设计以几何参数固定在 `src/icon.rs`，并由单测守着
//! （圆角透明 / 品牌橙 / 深墨 `>_` / 不像字母 X）。手画一张图等于把设计复制一份，
//! 改一次设计要改两处、必然漂移。所以 .ico / PNG / SVG 全部由同一份代码渲染后入库，
//! `build.rs` 只负责把 .ico 编进 exe 资源。
//!
//! 运行：`cargo run --example gen_icon`（只有改了 `src/icon.rs` 才需要重跑并提交产物）。
//! 产物分发（两处拷贝，文件名不同而已）：`xshell-web/assets/xshell-{256,512}.png`、
//! `xshell-test/site/icon-{192,256,512}.png` + `icon.svg`（改完记得在那边把 manifest 的
//! `?v=` 递增，否则已装应用不会触发换图标）。
//!
//! 编码策略：小尺寸用 BMP（所有 Windows 版本、所有 shell 路径都稳），128/256 用 PNG
//! （压缩后每张几 KB；全用 BMP 的话光 256 一个就是 263 KB）。

#[path = "../src/icon.rs"]
#[allow(dead_code)]
mod icon;

use std::fs;
use std::path::Path;

/// (边长, 是否用 PNG 编码)。256 在 ICONDIRENTRY 里宽高字节写 0。
const SIZES: [(u32, bool); 9] = [
    (16, false),
    (20, false),
    (24, false),
    (32, false),
    (40, false),
    (48, false),
    (64, false),
    (128, true),
    (256, true),
];

fn main() -> std::io::Result<()> {
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    fs::create_dir_all(&out_dir)?;

    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());
    for (size, png) in SIZES {
        let rgba = icon::rgba(size);
        assert_eq!(
            rgba.len(),
            (size * size * 4) as usize,
            "{size}px 图标的 RGBA 长度不对"
        );
        let encoded = if png {
            encode_png(size, &rgba)
        } else {
            encode_bmp(size, &rgba)
        };
        images.push((size, encoded));
    }

    let ico = build_ico(&images);
    let path = out_dir.join("xshell.ico");
    fs::write(&path, &ico)?;
    let detail: Vec<String> = images
        .iter()
        .map(|(size, data)| format!("{size}px/{}B", data.len()))
        .collect();
    println!(
        "写入 {}（共 {} 字节）：{}",
        path.display(),
        ico.len(),
        detail.join("  ")
    );

    // 栅格 / SVG：产品页、测试台、manifest 用的那几张，也从同一份几何出。
    for size in [192u32, 256, 512] {
        let out = out_dir.join(format!("xshell-{size}.png"));
        fs::write(&out, encode_png(size, &icon::rgba(size)))?;
        println!(
            "写入 {}（{} 字节）",
            out.display(),
            fs::metadata(&out)?.len()
        );
    }
    let maskable = out_dir.join("xshell-maskable-512.png");
    fs::write(&maskable, encode_png(512, &icon::rgba_maskable(512)))?;
    println!("写入 {}（maskable）", maskable.display());
    let svg = out_dir.join("xshell.svg");
    fs::write(&svg, icon::svg_markup())?;
    println!("写入 {}（panel / 测试台共用同一组常量）", svg.display());

    Ok(())
}

// -------------------- 编码 --------------------

/// PNG 段：RGBA8，由 `png` crate 做真压缩。
fn encode_png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("PNG 头");
        writer.write_image_data(rgba).expect("PNG 像素");
    }
    buf
}

/// BMP 段：`BITMAPINFOHEADER` + BGRA（自底向上）+ AND 掩码（全 0，透明度走 alpha 通道）。
fn encode_bmp(size: u32, rgba: &[u8]) -> Vec<u8> {
    let w = size as usize;
    let h = size as usize;
    // 1bpp 掩码每行按 4 字节对齐。
    let mask_row = w.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + w * h * 4 + mask_row * h);

    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight：XOR + AND
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&0u32.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            out.push(rgba[i + 2]); // B
            out.push(rgba[i + 1]); // G
            out.push(rgba[i]); // R
            out.push(rgba[i + 3]); // A
        }
    }
    out.resize(out.len() + mask_row * h, 0);
    out
}

/// 组装 ICO 文件：`ICONDIR` + N × `ICONDIRENTRY` + 各段数据。
fn build_ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = images.len() as u16;
    let mut out = Vec::with_capacity(
        6 + images.len() * 16 + images.iter().map(|(_, d)| d.len()).sum::<usize>(),
    );
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1（图标）
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6 + 16 * u32::from(count);
    for (size, data) in images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // 宽（256 写 0）
        out.push(dim); // 高（256 写 0）
        out.push(0); // 调色板颜色数
        out.push(0); // 保留
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // 位深
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images {
        out.extend_from_slice(data);
    }
    out
}

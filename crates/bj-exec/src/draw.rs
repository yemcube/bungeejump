//! Drawings the planner writes as SVG, made into pictures for painting apps (Paint, Photoshop,
//! GIMP, Krita, web whiteboards), which take a pasted image but not SVG text.

use anyhow::{anyhow, Result};
use resvg::{tiny_skia, usvg};
use std::sync::OnceLock;

/// The SVG as RGBA pixels on white, scaled down so its longer side is at most `max` pixels.
pub fn render_svg(svg: &str, max: u32) -> Result<(Vec<u8>, u32, u32)> {
    static FONTS: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    let fonts = FONTS.get_or_init(usvg::FontdbResolver::system);
    let res = usvg::Resolvers { font: fonts, ..Default::default() };
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &res).map_err(|e| anyhow!("the drawing is not valid SVG: {e}"))?;
    let size = tree.size();
    let (sw, sh) = (size.width().max(1.0), size.height().max(1.0));
    let k = (max as f32 / sw.max(sh)).min(1.0);
    let (w, h) = ((sw * k).round().max(1.0) as u32, (sh * k).round().max(1.0) as u32);
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or_else(|| anyhow!("drawing too large"))?;
    pm.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
    // Opaque (drawn on white), so the premultiplied pixels are the plain ones.
    Ok((pm.data().to_vec(), w, h))
}

/// Apps that take SVG as editable vector layers; everything else gets a picture.
pub fn takes_svg(process: &str, title: &str) -> bool {
    let p = process.to_lowercase();
    let t = title.to_lowercase();
    ["figma", "illustrator", "inkscape", "affinity designer", "sketch"].iter().any(|x| p.contains(x))
        || ["figma", "penpot"].iter().any(|x| t.contains(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_shapes() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect x="0" y="50" width="200" height="50" fill="#00ff00"/></svg>"##;
        let (px, w, h) = render_svg(svg, 1000).unwrap();
        assert_eq!((w, h), (200, 100));
        let at = |x: u32, y: u32| &px[((y * w + x) * 4) as usize..((y * w + x) * 4 + 3) as usize];
        assert_eq!(at(10, 10), &[255, 255, 255]);
        assert_eq!(at(10, 80), &[0, 255, 0]);
        assert!(render_svg("a house", 100).is_err());
        assert!(takes_svg("chrome.exe", "Untitled – Figma - Google Chrome"));
        assert!(!takes_svg("mspaint.exe", "Untitled - Paint"));
    }

    /// Render a file to a PNG to look at: BJ_SVG_IN=a.svg BJ_SVG_OUT=a.png cargo test render_file
    #[test]
    fn render_file() {
        let (Ok(i), Ok(o)) = (std::env::var("BJ_SVG_IN"), std::env::var("BJ_SVG_OUT")) else { return };
        let (px, w, h) = render_svg(&std::fs::read_to_string(i).unwrap(), 2400).unwrap();
        if let Ok(raw) = std::env::var("BJ_SVG_RAW") {
            let mut b = w.to_le_bytes().to_vec();
            b.extend_from_slice(&h.to_le_bytes());
            b.extend_from_slice(&px);
            std::fs::write(raw, b).unwrap();
        }
        let mut e = png::Encoder::new(std::fs::File::create(o).unwrap(), w, h);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&px).unwrap();
    }
}

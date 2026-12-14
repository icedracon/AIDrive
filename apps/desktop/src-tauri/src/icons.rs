// The tray icon is the app icon with a status dot drawn over its corner.
use tauri::image::Image;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Green,
    Amber,
    Red,
}

const BASE: &[u8] = include_bytes!("../icons/32x32.png");

pub fn tray(light: Light) -> Image<'static> {
    let base = Image::from_bytes(BASE).expect("bundled tray icon");
    let (w, h) = (base.width(), base.height());
    let mut rgba = base.rgba().to_vec();
    let color = match light {
        Light::Green => [0x16, 0xa3, 0x4a],
        Light::Amber => [0xf5, 0x9e, 0x0b],
        Light::Red => [0xdc, 0x26, 0x26],
    };
    let size = w.min(h) as f32;
    let (cx, cy) = (w as f32 - size * 0.27, h as f32 - size * 0.27);
    let radius = size * 0.25;
    let ring = (size / 16.0).max(1.0);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let cover = (radius + 0.5 - d).clamp(0.0, 1.0);
            if cover == 0.0 {
                continue;
            }
            let fill = if d < radius - ring {
                color
            } else {
                [0xff, 0xff, 0xff]
            };
            let i = ((y * w + x) * 4) as usize;
            for c in 0..3 {
                rgba[i + c] = (fill[c] as f32 * cover + rgba[i + c] as f32 * (1.0 - cover)) as u8;
            }
            rgba[i + 3] = (255.0 * cover + rgba[i + 3] as f32 * (1.0 - cover)) as u8;
        }
    }
    Image::new_owned(rgba, w, h)
}

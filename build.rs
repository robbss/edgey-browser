use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/edgey.ico");

    // The engine cache format depends on the adblock crate version (see `compute_filters_stamp`).
    println!("cargo:rerun-if-changed=Cargo.lock");
    let lock = fs::read_to_string("Cargo.lock").unwrap_or_default();
    let adblock_version = lock
        .lines()
        .skip_while(|l| l.trim() != "name = \"adblock\"")
        .nth(1)
        .and_then(|l| l.split('"').nth(1))
        .unwrap_or("unknown");
    println!("cargo:rustc-env=EDGEY_ADBLOCK_VERSION={adblock_version}");

    let icon_path = Path::new("assets/edgey.ico");
    if let Some(parent) = icon_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let ico_bytes = generate_edgey_ico();
    if fs::read(icon_path).ok().as_deref() != Some(ico_bytes.as_slice()) {
        fs::write(icon_path, ico_bytes).expect("failed to write assets/edgey.ico");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/edgey.ico");
        res.set("ProductName", "Edgey");
        res.set("FileDescription", "Edgey Browser");
        res.compile().expect("failed to compile Windows icon resource");
    }
}

/// Generates a crisp 32x32 32-bit BGRA BMP-in-ICO Carbon Matte (#101217) + Silver (#e2e8f0) blade "E" icon.
fn generate_edgey_ico() -> Vec<u8> {
    const W: usize = 32;
    const H: usize = 32;
    let mut pixels = vec![0u8; W * H * 4]; // BGRA, bottom-up for BMP

    let set_px = |buf: &mut [u8], x: usize, y_top: usize, r: u8, g: u8, b: u8, a: u8| {
        if x >= W || y_top >= H {
            return;
        }
        let y = H - 1 - y_top;
        let idx = (y * W + x) * 4;
        buf[idx] = b;
        buf[idx + 1] = g;
        buf[idx + 2] = r;
        buf[idx + 3] = a;
    };

    // Rounded Carbon Matte square (#101217) with subtle silver hairline border (#3a4252)
    for y in 0..H {
        for x in 0..W {
            let corner_cut = (x < 3 && y < 3 && x + y < 3)
                || (x >= W - 3 && y < 3 && (W - 1 - x) + y < 3)
                || (x < 3 && y >= H - 3 && x + (H - 1 - y) < 3)
                || (x >= W - 3 && y >= H - 3 && (W - 1 - x) + (H - 1 - y) < 3);
            if corner_cut {
                continue;
            }
            let on_border = x == 0
                || y == 0
                || x == W - 1
                || y == H - 1
                || (x + y == 3)
                || ((W - 1 - x) + y == 3)
                || (x + (H - 1 - y) == 3)
                || ((W - 1 - x) + (H - 1 - y) == 3);
            if on_border {
                set_px(&mut pixels, x, y, 0x4b, 0x55, 0x67, 0xff);
            } else {
                set_px(&mut pixels, x, y, 0x10, 0x12, 0x17, 0xff);
            }
        }
    }

    // Minimalist geometric Silver "E" blade (#e2e8f0)
    // Vertical spine
    for y in 7..25 {
        for x in 9..13 {
            set_px(&mut pixels, x, y, 0xe2, 0xe8, 0xf0, 0xff);
        }
    }
    // Top bar
    for y in 7..11 {
        for x in 9..23 {
            set_px(&mut pixels, x, y, 0xf8, 0xfa, 0xfc, 0xff);
        }
    }
    // Middle bar
    for y in 14..18 {
        for x in 9..20 {
            set_px(&mut pixels, x, y, 0xcb, 0xd5, 0xe1, 0xff);
        }
    }
    // Bottom bar
    for y in 21..25 {
        for x in 9..23 {
            set_px(&mut pixels, x, y, 0xe2, 0xe8, 0xf0, 0xff);
        }
    }

    // AND mask (32x32 1-bit padded to 4 bytes/row = 128 bytes, all 0 = use alpha channel)
    let and_mask = vec![0u8; H * 4];
    let bmp_header_len = 40u32;
    let image_size = bmp_header_len + (pixels.len() + and_mask.len()) as u32;

    let mut ico = Vec::with_capacity(6 + 16 + image_size as usize);
    // ICONDIR (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // count = 1
    // ICONDIRENTRY (16 bytes)
    ico.push(W as u8);
    ico.push(H as u8);
    ico.push(0); // colors
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&image_size.to_le_bytes());
    ico.extend_from_slice(&(6u32 + 16u32).to_le_bytes()); // offset
    // BITMAPINFOHEADER (40 bytes)
    ico.extend_from_slice(&bmp_header_len.to_le_bytes());
    ico.extend_from_slice(&(W as i32).to_le_bytes());
    ico.extend_from_slice(&((H * 2) as i32).to_le_bytes()); // doubled height for XOR+AND
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    ico.extend_from_slice(&((pixels.len() + and_mask.len()) as u32).to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    // Pixel data + AND mask
    ico.extend_from_slice(&pixels);
    ico.extend_from_slice(&and_mask);
    ico
}
